//! Look-ups: the app side of tag providers (design §7, review D1).
//!
//! "Look-up" is the word the UI uses for a provider: something Archivist can ask about
//! a file (Open Library, an AI model, a script). Definitions live in `library.toml`
//! (`[providers]`); a look-up runs only after *this computer* allowed it (the core's
//! approval store, keyed by library, provider and config hash). This module
//!
//! - lists the look-ups with plain-language summaries and status ([`describe`]),
//! - edits `[providers]` in `library.toml` for the two common cases (an AI model, Open
//!   Library), the enabled list and the `auto` switch through the core's writer
//!   (`archivist_core::providers::{add, remove, set_enabled, set_auto}`, which keeps
//!   comments and unknown keys),
//! - runs the allowed look-ups on a background thread with `providers://progress`
//!   events ([`spawn`]), started by `providers_run` or after a scan when
//!   `[providers] auto = true`.
//!
//! Listing and changing look-ups needs only the library root and id, never the
//! library lock, so it works while a scan or Organize run holds the library.
//!
//! API keys and logins (Metron) go straight from the command to the system keychain;
//! they are never sent back to the webview (only whether one is saved, and Metron's
//! user name). The two sign-up pages open in the system browser through
//! [`service_page`] (the webview has no opener permission).

use crate::{
    dto::{
        AiModel, Lookup, LookupDraft, LookupFailure, LookupProgress, LookupResult, LookupSkipped,
        ThumbReady, ThumbsReady,
    },
    state::lock,
    thumbs::{CoverFeed, READY_EVENT},
};
use archivist_core::{
    library::CONFIG_FILE,
    providers::{self, Credential, ModelsError, ProviderDraft, Service, MAX_TEXT_CHARS},
    ContentHash, Library, ProviderEnv, ProviderInfo, ProviderPhase, ProviderProgress,
    ProviderReport, ProviderScope, ProviderSink, META_DIR,
};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use toml_edit::{DocumentMut, Item};

pub const PROGRESS_EVENT: &str = "providers://progress";
/// Everything that changes the library waits while a look-up run holds it.
pub const LOOKING_UP: &str =
    "Archivist is checking your items with a look-up. You can do this as soon as it's done.";
/// `providers_run` while a scan runs.
pub const SCANNING: &str =
    "Archivist is still looking through your files. You can ask as soon as it's done.";
pub const NONE_READY: &str =
    "No look-up is allowed on this computer yet. You can allow one in Settings › Look-ups.";
/// `providers_run` when the allowed look-ups all still need a login or key.
const NEEDS_CREDENTIAL: &str =
    "The allowed look-ups still need your login or API key. You can add it in Settings › Look-ups.";
const CHANGED: &str =
    "This look-up was changed since you looked at it. Please check it again before allowing it.";
const GONE: &str = "That look-up isn't in this library any more. Try refreshing.";
const ADDRESS_CHANGED: &str =
    "The address of this look-up changed. Please check it again before saving a key.";
const PLAIN_HTTP: &str =
    "This address isn't encrypted (http://), so Archivist never sends a key there. Use an https:// address.";
const MALFORMED: &str =
    "The look-up settings in this library's settings file can't be changed here. Please fix them in .archivist/library.toml.";
const NOT_SAVED: &str = "Couldn't save the library settings";
const PANIC: &str = "Something went wrong while asking the look-up. Please try again.";
/// At most ~10 progress events per second.
const EMIT_EVERY: Duration = Duration::from_millis(100);
/// Failures listed on the result (the counts cover all).
const MAX_FAILURES: usize = 20;

type Res<T> = Result<T, String>;

// ---- Where approvals and keys live ------------------------------------------------

/// Tests manage this to use their own approval and key stores (never the real
/// keychain or this user's approval file).
pub struct TestEnv(pub ProviderEnv);

/// This user's approval store and the system keychain (or the test stores).
pub fn env<R: Runtime>(app: &AppHandle<R>) -> Res<ProviderEnv> {
    if let Some(test) = app.try_state::<TestEnv>() {
        return Ok(test.0.clone());
    }
    ProviderEnv::system()
        .map_err(|e| format!("Archivist couldn't read this computer's look-up settings ({e})."))
}

// ---- Reading library.toml ----------------------------------------------------------

fn config_path(root: &Path) -> PathBuf {
    root.join(META_DIR).join(CONFIG_FILE)
}

/// What the app needs to know about a definition besides the core's [`ProviderInfo`].
#[derive(Debug, Clone, Default)]
pub struct Def {
    pub kind: Option<String>,
    pub model: Option<String>,
    pub text_chars: usize,
}

/// `[providers]`, read leniently (the core reports what is wrong with it).
#[derive(Debug, Clone, Default)]
pub struct Defs {
    pub auto: bool,
    pub enabled: Vec<String>,
    pub tables: BTreeMap<String, Def>,
}

impl Defs {
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty() && self.enabled.is_empty()
    }

    /// The kind of look-up `id` (a built-in may be enabled without a table).
    fn kind(&self, id: &str) -> &str {
        match self.tables.get(id).and_then(|d| d.kind.as_deref()) {
            Some(kind) => kind,
            None => BUILT_INS.iter().find(|b| **b == id).copied().unwrap_or(""),
        }
    }

    fn ids(&self) -> Vec<String> {
        let mut ids = self.enabled.clone();
        let extra: Vec<String> = self
            .tables
            .keys()
            .filter(|id| !self.enabled.contains(id))
            .cloned()
            .collect();
        ids.extend(extra);
        ids
    }
}

pub fn read_defs(root: &Path) -> Defs {
    let mut defs = Defs::default();
    let Ok(text) = fs::read_to_string(config_path(root)) else {
        return defs;
    };
    let Ok(doc) = text.parse::<DocumentMut>() else {
        return defs;
    };
    let Some(section) = doc.get("providers").and_then(Item::as_table_like) else {
        return defs;
    };
    for (key, item) in section.iter() {
        match key {
            "auto" => defs.auto = item.as_bool().unwrap_or(false),
            "enabled" => {
                defs.enabled = item
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
            }
            id => {
                let Some(table) = item.as_table_like() else {
                    continue;
                };
                let text = |k: &str| table.get(k).and_then(Item::as_str).map(str::to_owned);
                let text_chars = table
                    .get("send")
                    .and_then(Item::as_table_like)
                    .and_then(|s| s.get("text_chars"))
                    .and_then(Item::as_integer)
                    .map_or(0, |n| usize::try_from(n).unwrap_or(0).min(MAX_TEXT_CHARS));
                defs.tables.insert(
                    id.to_owned(),
                    Def {
                        kind: text("kind"),
                        model: text("model"),
                        text_chars,
                    },
                );
            }
        }
    }
    defs
}

/// The built-in look-ups, whose id is also their kind when no table names one.
const BUILT_INS: [&str; 4] = ["openlibrary", "metron", "comicvine", "tmdb"];

/// Look-up id → (kind, plain name).
pub type Names = HashMap<String, (String, String)>;

/// Plain names: "Open Library", "Metron", "ComicVine", "Your AI model" (or "AI model
/// “x”" when there are several), "Your script “tag”".
pub fn names(defs: &Defs) -> Names {
    let ids = defs.ids();
    let models = ids.iter().filter(|id| defs.kind(id) == "llm").count();
    ids.iter()
        .map(|id| {
            let kind = defs.kind(id).to_owned();
            let name = match kind.as_str() {
                "openlibrary" => "Open Library".to_owned(),
                "metron" => "Metron".to_owned(),
                "comicvine" => "ComicVine".to_owned(),
                "tmdb" => "TMDB".to_owned(),
                "llm" if models <= 1 => "Your AI model".to_owned(),
                "llm" => {
                    let model = defs.tables.get(id).and_then(|d| d.model.clone());
                    format!("AI model “{}”", model.unwrap_or_else(|| id.clone()))
                }
                "command" => format!("Your script “{id}”"),
                _ => format!("“{id}”"),
            };
            (id.clone(), (kind, name))
        })
        .collect()
}

/// Names of the look-ups of the library at `root` (for clues).
pub fn names_at(root: &Path) -> Names {
    names(&read_defs(root))
}

fn name_of(names: &Names, id: &str) -> String {
    names
        .get(id)
        .map(|n| n.1.clone())
        .unwrap_or_else(|| format!("“{id}”"))
}

/// The heading of a look-up's row: what the built-ins are for ("Comic details from
/// Metron"); the name for everything else.
fn title_of(kind: &str, name: &str) -> String {
    match kind {
        "openlibrary" => format!("Book details from {name}"),
        "metron" | "comicvine" => format!("Comic details from {name}"),
        "tmdb" => format!("Movie and TV details from {name}"),
        _ => name.to_owned(),
    }
}

fn credential_str(c: Credential) -> &'static str {
    match c {
        Credential::None => "none",
        Credential::ApiKey => "api-key",
        Credential::Login => "login",
    }
}

/// Whether a look-up has what it needs from the keychain to run.
fn has_needed_credential(info: &ProviderInfo) -> bool {
    !info.credential_required || info.has_key
}

// ---- Describing ---------------------------------------------------------------------

fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// A core [`ProviderInfo`] in plain words.
fn lookup_of(info: &ProviderInfo, defs: &Defs, names: &Names) -> Lookup {
    let def = defs.tables.get(&info.id).cloned().unwrap_or_default();
    let origin = info.origin.clone();
    let local = info.local;
    // Where data goes: the whole address (a key is bound to it, not only the host).
    let address = info
        .key_for
        .clone()
        .or_else(|| info.endpoint.clone())
        .or_else(|| origin.clone());
    let place = address
        .as_deref()
        .map(|o| {
            if local {
                format!("{o} (on this computer)")
            } else if o.starts_with("http://") {
                format!("{o} (not encrypted)")
            } else {
                o.to_owned()
            }
        })
        .unwrap_or_default();
    let summary = match (info.error.as_deref(), info.kind.as_str()) {
        (Some(error), _) => format!("This look-up can't be used: {error}."),
        (None, "llm") => {
            let text = if def.text_chars > 0 {
                format!(
                    " and the first {} characters of text",
                    thousands(def.text_chars)
                )
            } else {
                String::new()
            };
            format!("Sends file names, folders, details read from the files{text} to {place}.")
        }
        (None, "openlibrary") => {
            format!("Looks up books by their ISBN, or their title and author, at {place}.")
        }
        (None, "command") => format!(
            "Runs {} for each file, in a temporary folder of its own.",
            info.runs.as_deref().unwrap_or_default()
        ),
        (None, _) => info.summary.clone(),
    };
    let status = if info.error.is_some() {
        "problem"
    } else if info.approved {
        "allowed"
    } else if info.changed {
        "changed"
    } else {
        "not-allowed"
    };
    let name = name_of(names, &info.id);
    Lookup {
        id: info.id.clone(),
        kind: info.kind.clone(),
        title: title_of(&info.kind, &name),
        name,
        status,
        problem: info.error.clone(),
        summary,
        sends: info
            .sends
            .iter()
            .filter(|s| !s.starts_with('('))
            .map(|s| capitalized(s))
            .collect(),
        runs: info.runs.clone(),
        address: info.endpoint.clone(),
        origin,
        key_for: info.key_for.clone(),
        local,
        model: def.model,
        credential: credential_str(info.credential),
        credential_required: info.credential_required,
        account: info.account.clone(),
        has_credential: info.has_key,
        enabled: info.enabled,
        ready: info.approved && info.enabled && info.error.is_none() && has_needed_credential(info),
        config_hash: info.config_hash.clone(),
    }
}

fn core_err(e: archivist_core::Error) -> String {
    use archivist_core::Error as E;
    match e {
        E::Conflict(_) => CHANGED.into(),
        E::Provider(msg) => format!("This look-up can't be used ({msg})."),
        other => format!("Something went wrong with the look-ups ({other})."),
    }
}

/// The library a look-up command acts on: its root and id (no library lock needed).
#[derive(Debug, Clone, Copy)]
pub struct Lib<'a> {
    pub root: &'a Path,
    pub id: &'a str,
}

impl<'a> Lib<'a> {
    pub fn of(library: &'a Library) -> Self {
        Lib {
            root: library.root(),
            id: &library.config().id,
        }
    }
}

fn infos(lib: Lib, env: &ProviderEnv) -> Res<Vec<ProviderInfo>> {
    providers::configured_at(lib.root, lib.id, env).map_err(core_err)
}

/// The library's look-ups with this computer's status. Touches neither the approval
/// store nor the keychain when the library defines none.
pub fn describe<R: Runtime>(app: &AppHandle<R>, lib: Lib) -> Res<Vec<Lookup>> {
    let defs = read_defs(lib.root);
    if defs.is_empty() {
        return Ok(Vec::new());
    }
    let env = env(app)?;
    let names = names(&defs);
    Ok(infos(lib, &env)?
        .iter()
        .map(|i| lookup_of(i, &defs, &names))
        .collect())
}

/// How many look-ups would run when asked (allowed here, enabled, valid, with their
/// login or key).
pub fn ready_count<R: Runtime>(app: &AppHandle<R>, lib: Lib) -> Res<usize> {
    Ok(describe(app, lib)?.iter().filter(|l| l.ready).count())
}

/// Why nothing would run when asked, in plain words (`providers_run`).
pub fn none_ready<R: Runtime>(app: &AppHandle<R>, lib: Lib) -> String {
    let waiting_for_credential = describe(app, lib).is_ok_and(|list| {
        list.iter()
            .any(|l| l.status == "allowed" && l.enabled && !l.ready)
    });
    if waiting_for_credential {
        NEEDS_CREDENTIAL.into()
    } else {
        NONE_READY.into()
    }
}

/// Whether the allowed look-ups run after each scan: the library asks for it **and**
/// this computer turned it on (review P8: a synced `library.toml` alone never does).
pub fn auto_on<R: Runtime>(app: &AppHandle<R>, lib: Lib) -> bool {
    let defs = read_defs(lib.root);
    defs.auto && env(app).is_ok_and(|env| providers::auto_at(lib.root, lib.id, &env))
}

/// After a scan: whether to ask the allowed look-ups now.
pub fn wants_auto<R: Runtime>(app: &AppHandle<R>, lib: Lib) -> bool {
    let defs = read_defs(lib.root);
    !defs.is_empty() && auto_on(app, lib) && ready_count(app, lib).unwrap_or(0) > 0
}

fn find(lib: Lib, env: &ProviderEnv, id: &str) -> Res<ProviderInfo> {
    infos(lib, env)?
        .into_iter()
        .find(|i| i.id == id)
        .ok_or_else(|| GONE.to_owned())
}

/// A failed `[providers]` edit in plain words.
fn edit_err(e: archivist_core::Error) -> String {
    use archivist_core::Error as E;
    match e {
        E::Provider(_) | E::InvalidConfig(_) => MALFORMED.into(),
        other => format!("{NOT_SAVED} ({other})."),
    }
}

// ---- Actions ------------------------------------------------------------------------

/// What the native confirmation of allowing a look-up says (review P4). Built here, in
/// Rust, from the core's description of the definition as it is now: the page only
/// names which look-up, never what the dialog says.
#[derive(Debug, Clone)]
pub struct AllowPrompt {
    pub title: String,
    pub message: String,
    /// The definition the text describes; allowing approves exactly this one.
    pub config_hash: String,
}

/// The confirmation for allowing look-up `id`, whose definition the page showed as
/// `config_hash` (refused when it changed since).
pub fn allow_prompt<R: Runtime>(
    app: &AppHandle<R>,
    lib: Lib,
    id: &str,
    config_hash: &str,
) -> Res<AllowPrompt> {
    let env = env(app)?;
    let info = find(lib, &env, id)?;
    if let Some(error) = &info.error {
        return Err(format!("This look-up can't be used ({error})."));
    }
    if info.config_hash != config_hash {
        return Err(CHANGED.into());
    }
    let defs = read_defs(lib.root);
    let names = names(&defs);
    let lookup = lookup_of(&info, &defs, &names);
    let name = providers::printable(&lookup.name);
    let sends: String = lookup.sends.iter().map(|s| format!("\n  • {s}")).collect();
    let message = if info.kind == "command" {
        format!(
            "{name} runs a program on this computer, with your permissions, once for each \
             file you ask about:\n\n{}\n\nIt receives:{sends}\n\nOnly allow it if you trust \
             whoever set up this library. It stays allowed only while its settings and files \
             stay exactly as they are now.",
            info.runs.as_deref().unwrap_or_default()
        )
    } else {
        let address = info
            .key_for
            .as_deref()
            .or(info.endpoint.as_deref())
            .unwrap_or_default();
        let place = if info.local {
            format!("{address} (on this computer)")
        } else if address.starts_with("http://") {
            format!("{address} (not encrypted)")
        } else {
            address.to_owned()
        };
        format!(
            "For each file you ask about, {name} sends to {place}:{sends}\n\nIt stays \
             allowed only while its settings stay exactly as they are now."
        )
    };
    Ok(AllowPrompt {
        title: format!("Allow {name} on this computer?"),
        message,
        config_hash: info.config_hash,
    })
}

/// Tests manage this instead of showing the native dialog: the answer to give, and
/// the prompts that would have been shown.
#[derive(Default)]
pub struct TestConfirm {
    pub answer: std::sync::atomic::AtomicBool,
    pub shown: Mutex<Vec<String>>,
}

/// Ask the user in a native dialog (review P4). The page can ask for the dialog, but
/// only a person can answer it: a script in the webview cannot click it, read it or
/// change its text. Blocks until answered, so call it without holding app state.
pub fn confirm<R: Runtime>(app: &AppHandle<R>, prompt: &AllowPrompt) -> bool {
    if let Some(test) = app.try_state::<TestConfirm>() {
        lock(&test.shown).push(format!("{}\n{}", prompt.title, prompt.message));
        return test.answer.load(Ordering::Acquire);
    }
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let mut dialog = app
        .dialog()
        .message(prompt.message.clone())
        .title(prompt.title.clone())
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Allow".into(),
            "Cancel".into(),
        ));
    if let Some(window) = app.get_webview_window("main") {
        dialog = dialog.parent(&window);
    }
    dialog.blocking_show()
}

/// Allow look-up `id` on this computer for the definition the user confirmed in the
/// native dialog ([`allow_prompt`] / [`confirm`]; `config_hash` from the prompt), and
/// make sure it is enabled. Only `provider_allow` calls this, after the user said yes.
pub fn allow<R: Runtime>(app: &AppHandle<R>, lib: Lib, id: &str, config_hash: &str) -> Res<()> {
    let env = env(app)?;
    find(lib, &env, id)?;
    providers::approve_at(lib.root, lib.id, &env, id, config_hash).map_err(core_err)?;
    providers::set_enabled(lib.root, id, true).map_err(edit_err)
}

pub fn revoke<R: Runtime>(app: &AppHandle<R>, lib: Lib, id: &str) -> Res<()> {
    let env = env(app)?;
    providers::revoke_at(lib.id, &env, id)
        .map(drop)
        .map_err(core_err)
}

/// Look-up `id` and its address, checked against the address the user was shown
/// (`key_for`: a key or login is only ever saved for, and sent to, that endpoint).
fn key_endpoint(
    lib: Lib,
    env: &ProviderEnv,
    id: &str,
    key_for: &str,
) -> Res<(ProviderInfo, String)> {
    let info = find(lib, env, id)?;
    if info.credential == Credential::None {
        return Err("This look-up doesn't use a key.".into());
    }
    match (info.endpoint.clone(), &info.key_for) {
        (Some(_), Some(current))
            if current == key_for && !info.local && current.starts_with("http://") =>
        {
            Err(PLAIN_HTTP.into())
        }
        (Some(endpoint), Some(current)) if current == key_for => Ok((info, endpoint)),
        _ => Err(ADDRESS_CHANGED.into()),
    }
}

fn key_err(e: archivist_core::Error) -> String {
    format!("The key couldn't be saved in this computer's keychain ({e}).")
}

/// Save an API key (AI models, ComicVine, TMDB) or a Metron API token.
pub fn set_key<R: Runtime>(
    app: &AppHandle<R>,
    lib: Lib,
    id: &str,
    key_for: &str,
    key: &str,
) -> Res<()> {
    let key = key.trim();
    if key.is_empty() {
        return Err("Please paste the key first.".into());
    }
    let env = env(app)?;
    let (info, endpoint) = key_endpoint(lib, &env, id, key_for)?;
    // A secret with ':' is read as "user:password".
    if info.credential == Credential::Login && key.contains(':') {
        return Err("That doesn't look like a Metron API token. To use your user name and password, choose “Use your login instead”.".into());
    }
    providers::set_key_in(env.secrets.as_ref(), &endpoint, key).map_err(key_err)
}

/// Save a user name and password (Metron) for the origin the user was shown.
pub fn set_login<R: Runtime>(
    app: &AppHandle<R>,
    lib: Lib,
    id: &str,
    key_for: &str,
    user: &str,
    password: &str,
) -> Res<()> {
    let user = user.trim();
    if user.is_empty() {
        return Err("Please enter your user name.".into());
    }
    if user.contains(':') {
        return Err("A user name can't contain “:”. Please check it.".into());
    }
    // Spaces may belong to a password; only a stray line break from pasting is dropped.
    let password = password.trim_end_matches(['\r', '\n']);
    if password.trim().is_empty() {
        return Err("Please enter your password.".into());
    }
    let env = env(app)?;
    let (info, endpoint) = key_endpoint(lib, &env, id, key_for)?;
    if info.credential != Credential::Login {
        return Err("This look-up uses an API key, not a login.".into());
    }
    providers::set_login_in(env.secrets.as_ref(), &endpoint, user, password)
        .map_err(|e| format!("The login couldn't be saved in this computer's keychain ({e})."))
}

/// Remove the saved key or login.
pub fn clear_key<R: Runtime>(app: &AppHandle<R>, lib: Lib, id: &str, key_for: &str) -> Res<()> {
    let env = env(app)?;
    let (_, endpoint) = key_endpoint(lib, &env, id, key_for)?;
    providers::clear_key_in(env.secrets.as_ref(), &endpoint)
        .map_err(|e| format!("The key couldn't be removed from this computer's keychain ({e})."))
}

/// The pages the app may open in the system browser (nothing else: the webview names
/// one, never a URL).
pub fn service_page(page: &str) -> Res<&'static str> {
    match page {
        "metron-signup" => Ok("https://metron.cloud/accounts/signup/"),
        "comicvine-api" => Ok("https://comicvine.gamespot.com/api/"),
        "tmdb-api" => Ok("https://www.themoviedb.org/settings/api"),
        "openai-keys" => Ok("https://platform.openai.com/api-keys"),
        "claude-keys" => Ok("https://platform.claude.com/settings/keys"),
        "gemini-keys" => Ok("https://aistudio.google.com/apikey"),
        "openrouter-keys" => Ok("https://openrouter.ai/settings/keys"),
        _ => Err("That page can't be opened from here.".into()),
    }
}

/// The models of an AI service (by name, never a URL from the webview), for the key just
/// typed or, when that is empty, the one saved for the service. Nothing is saved.
pub fn models<R: Runtime>(app: &AppHandle<R>, service: &str, key: &str) -> Res<Vec<AiModel>> {
    let service = Service::from_id(service).ok_or("Archivist doesn't know that AI service.")?;
    let env = env(app)?;
    let key = Some(key.trim()).filter(|k| !k.is_empty());
    let name = service.name();
    let models =
        providers::service_models(service, key, env.secrets.as_ref()).map_err(|e| match e {
            ModelsError::Unreachable(_) if service.local() => {
                format!(
                    "{name} doesn't seem to be running on this computer. Start it and try again."
                )
            }
            ModelsError::Unreachable(why) => {
                format!("Couldn't reach {name}. Please check your internet connection ({why}).")
            }
            ModelsError::KeyRefused => {
                format!("{name} didn't accept this key. Please check that you copied all of it.")
            }
            ModelsError::Other(why) => format!("{name} didn't send its list of models ({why})."),
        })?;
    Ok(models
        .into_iter()
        .map(|m| AiModel {
            id: m.id,
            name: m.name,
        })
        .collect())
}

/// Add a look-up to `library.toml` (enabled, not allowed yet). Returns its id.
pub fn add(lib: Lib, draft: &LookupDraft) -> Res<String> {
    let draft = match draft {
        LookupDraft::Openlibrary => ProviderDraft::OpenLibrary,
        LookupDraft::Metron => ProviderDraft::Metron,
        LookupDraft::Comicvine => ProviderDraft::ComicVine,
        LookupDraft::Tmdb => ProviderDraft::Tmdb,
        LookupDraft::Llm {
            address,
            model,
            text_chars,
        } => {
            let address = address.trim();
            if providers::origin(address).is_err() {
                return Err("That address doesn't look right. It should start with http:// or https://, for example http://localhost:11434/v1.".into());
            }
            let model = model.trim();
            if model.is_empty() {
                return Err("Please enter the model's name, for example qwen2.5:14b.".into());
            }
            ProviderDraft::Llm {
                endpoint: address.to_owned(),
                model: model.to_owned(),
                text_chars: (*text_chars).min(MAX_TEXT_CHARS),
            }
        }
    };
    providers::add(lib.root, &draft).map_err(edit_err)
}

/// Remove look-up `id` from `library.toml` and withdraw this computer's permission.
pub fn remove<R: Runtime>(app: &AppHandle<R>, lib: Lib, id: &str) -> Res<()> {
    if !providers::remove(lib.root, id).map_err(edit_err)? {
        return Err(GONE.to_owned());
    }
    // Never fails the removal itself.
    if let Ok(env) = env(app) {
        let _ = providers::revoke_at(lib.id, &env, id);
    }
    Ok(())
}

/// "Ask automatically after each scan": `[providers] auto` (the library's intent) and
/// this computer's consent (review P8), both set together.
pub fn set_auto<R: Runtime>(app: &AppHandle<R>, lib: Lib, auto: bool) -> Res<()> {
    let env = env(app)?;
    providers::set_auto_here(lib.root, lib.id, &env, auto).map_err(edit_err)
}

// ---- Running ------------------------------------------------------------------------

/// The look-up run of an open library (at most one at a time).
#[derive(Default)]
pub struct LookupTask {
    running: AtomicBool,
    cancel: AtomicBool,
    /// Set when the library is closed or replaced: no further events.
    detached: AtomicBool,
    last: Mutex<Option<LookupProgress>>,
}

impl LookupTask {
    pub fn running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// Take the run slot; false when a run is going on.
    pub fn claim(&self) -> bool {
        !self.running.swap(true, Ordering::AcqRel)
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    /// The running look-up's latest progress.
    pub fn status(&self) -> Option<LookupProgress> {
        if !self.running() {
            return None;
        }
        lock(&self.last).clone()
    }

    /// Stop quietly (library closed): cancel, and wait up to `wait` for the run to
    /// let go of the library (a request in flight finishes first).
    pub fn stop(&self, wait: Duration) {
        self.detached.store(true, Ordering::Release);
        self.cancel();
        let start = Instant::now();
        while self.running() && start.elapsed() < wait {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Rate-limits `providers://progress`; phase and look-up changes always go out.
struct Throttle<'a, R: Runtime> {
    app: &'a AppHandle<R>,
    task: &'a LookupTask,
    automatic: bool,
    last_emit: Mutex<(Option<Instant>, &'static str, String)>,
}

impl<R: Runtime> Throttle<'_, R> {
    fn emit(&self, p: LookupProgress) {
        let terminal = matches!(p.phase, "done" | "cancelled" | "error");
        *lock(&self.task.last) = (!terminal).then(|| p.clone());
        if !self.task.detached.load(Ordering::Acquire) {
            let _ = self.app.emit(PROGRESS_EVENT, p);
        }
    }

    fn progress(&self, update: ProviderProgress, names: &Names) {
        let phase = match update.phase {
            ProviderPhase::Asking => "asking",
            ProviderPhase::Analyzing => "analyzing",
            ProviderPhase::Covers => "covers",
        };
        {
            let mut last = lock(&self.last_emit);
            let due = last.0.is_none_or(|t| t.elapsed() >= EMIT_EVERY);
            if !due && last.1 == phase && last.2 == update.provider {
                return;
            }
            *last = (Some(Instant::now()), phase, update.provider.clone());
        }
        self.emit(LookupProgress {
            lookup: (!update.provider.is_empty()).then(|| name_of(names, &update.provider)),
            done: update.done,
            total: update.total,
            current_path: update.current_path,
            ..LookupProgress::phase(phase, self.automatic)
        });
    }
}

/// Passes a run's progress on, and its covers as they arrive (`thumbs://ready`).
struct Sink<'a, R: Runtime> {
    throttle: &'a Throttle<'a, R>,
    names: &'a Names,
    covers: Option<CoverFeed>,
}

impl<R: Runtime> Sink<'_, R> {
    fn send(&self, items: Vec<ThumbReady>) {
        if !items.is_empty() && !self.throttle.task.detached.load(Ordering::Acquire) {
            let _ = self.throttle.app.emit(READY_EVENT, ThumbsReady { items });
        }
    }

    /// The covers of the last moments.
    fn flush(&self) {
        if let Some(covers) = &self.covers {
            self.send(covers.take());
        }
    }
}

impl<R: Runtime> ProviderSink for Sink<'_, R> {
    fn progress(&self, update: ProviderProgress) {
        self.throttle.progress(update, self.names);
        if let Some(covers) = &self.covers {
            self.send(covers.due());
        }
    }

    fn cover(&self, hash: &ContentHash) {
        if let Some(covers) = &self.covers {
            covers.add(hash);
            self.send(covers.due());
        }
    }
}

fn result_of(report: &ProviderReport, names: &Names) -> LookupResult {
    let sum = |f: fn(&archivist_core::providers::ProviderRunStats) -> usize| {
        report.providers.iter().map(f).sum::<usize>() as u64
    };
    LookupResult {
        items: report.items as u64,
        answered: report.answered as u64,
        touched: report.touched as u64,
        failed: sum(|s| s.failed),
        reused: sum(|s| s.cached),
        asked: sum(|s| s.asked),
        covers: sum(|s| s.covers),
        asked_lookups: report
            .providers
            .iter()
            .map(|s| name_of(names, &s.id))
            .collect(),
        not_allowed: report
            .not_approved
            .iter()
            .map(|id| name_of(names, id))
            .collect(),
        missing_credential: report
            .missing_credential
            .iter()
            .map(|(id, _)| LookupSkipped {
                id: id.clone(),
                lookup: name_of(names, id),
                credential: match names.get(id).map(|n| n.0.as_str()) {
                    Some("metron") => "login",
                    _ => "api-key",
                },
            })
            .collect(),
        failures: report
            .failures
            .iter()
            .take(MAX_FAILURES)
            .map(|f| LookupFailure {
                lookup: name_of(names, &f.provider),
                path: f.path.clone(),
                message: f.message.clone(),
            })
            .collect(),
    }
}

/// Run the allowed look-ups over `scope` on a background thread. The caller has
/// [`LookupTask::claim`]ed the run.
pub fn spawn<R: Runtime>(
    app: &AppHandle<R>,
    library: Arc<Mutex<Library>>,
    task: Arc<LookupTask>,
    scope: ProviderScope,
    automatic: bool,
) -> Res<()> {
    task.cancel.store(false, Ordering::Release);
    task.detached.store(false, Ordering::Release);
    *lock(&task.last) = Some(LookupProgress::phase("asking", automatic));
    let app = app.clone();
    let worker = task.clone();
    std::thread::Builder::new()
        .name("archivist-lookups".into())
        .spawn(move || run(&app, &library, &worker, &scope, automatic))
        .map(drop)
        .map_err(|e| {
            task.running.store(false, Ordering::Release);
            format!("Couldn't start the look-up ({e}).")
        })
}

fn run<R: Runtime>(
    app: &AppHandle<R>,
    library: &Mutex<Library>,
    task: &LookupTask,
    scope: &ProviderScope,
    automatic: bool,
) {
    let throttle = Throttle {
        app,
        task,
        automatic,
        last_emit: Mutex::new((None, "", String::new())),
    };
    throttle.emit(LookupProgress::phase("asking", automatic));
    // A panic must still end the run, or the library stays busy.
    let outcome = catch_unwind(AssertUnwindSafe(|| -> Res<(LookupResult, bool)> {
        let env = env(app)?;
        let mut library = lock(library);
        let names = names_at(library.root());
        let sink = Sink {
            throttle: &throttle,
            names: &names,
            // Covers are a nicety: without the feed they show when the run is over.
            covers: CoverFeed::new(&library).ok(),
        };
        let report = library.providers_run_with(&env, scope, &sink, &task.cancel);
        sink.flush();
        let report =
            report.map_err(|e| format!("The look-up stopped because of an error ({e})."))?;
        Ok((result_of(&report, &names), report.cancelled))
    }))
    .unwrap_or_else(|_| Err(PANIC.into()));
    let event = match outcome {
        Ok((result, cancelled)) => LookupProgress {
            result: Some(result),
            ..LookupProgress::phase(if cancelled { "cancelled" } else { "done" }, automatic)
        },
        Err(error) => LookupProgress {
            error: Some(error),
            ..LookupProgress::phase("error", automatic)
        },
    };
    task.running.store(false, Ordering::Release);
    throttle.emit(event);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library() -> (tempfile::TempDir, Library) {
        archivist_core::home::isolate_for_tests();
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::create(dir.path(), "Books", "books").unwrap();
        (dir, lib)
    }

    #[test]
    fn adding_keeps_comments_and_unknown_keys() {
        let (dir, lib) = library();
        let path = config_path(dir.path());
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str(
            "\n# my look-ups\n[providers]\nfuture = \"keep\"\n\n[providers.mine]\nkind = \"command\" # hand-written\ncommand = [\"python\", \"tag.py\"]\n",
        );
        fs::write(&path, text).unwrap();

        let id = add(
            Lib::of(&lib),
            &LookupDraft::Llm {
                address: " http://localhost:11434/v1 ".into(),
                model: "qwen2.5:14b".into(),
                text_chars: 4000,
            },
        )
        .unwrap();
        assert_eq!(id, "ai-model");
        assert_eq!(
            add(Lib::of(&lib), &LookupDraft::Openlibrary).unwrap(),
            "openlibrary"
        );
        let again = add(
            Lib::of(&lib),
            &LookupDraft::Llm {
                address: "https://api.example.com/v1".into(),
                model: "big".into(),
                text_chars: 0,
            },
        )
        .unwrap();
        assert_eq!(again, "ai-model-2");
        providers::set_auto(lib.root(), true).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# my look-ups"), "{text}");
        assert!(text.contains("# hand-written"), "{text}");
        assert!(text.contains("future = \"keep\""), "{text}");
        let defs = read_defs(dir.path());
        assert!(defs.auto);
        assert_eq!(defs.enabled, ["ai-model", "openlibrary", "ai-model-2"]);
        assert_eq!(defs.tables["ai-model"].text_chars, 4000);
        assert_eq!(
            defs.tables["ai-model"].model.as_deref(),
            Some("qwen2.5:14b")
        );
        let names = names(&defs);
        assert_eq!(names["openlibrary"].1, "Open Library");
        assert_eq!(names["ai-model"].1, "AI model “qwen2.5:14b”");
        assert_eq!(names["mine"].1, "Your script “mine”");

        // The core reads what was written.
        let section = text.parse::<DocumentMut>().unwrap();
        assert!(section["providers"]["ai-model"]["send"]["text_chars"].is_integer());
        let env = ProviderEnv::new(
            providers::Approvals::at(dir.path().join("approvals.json")),
            Arc::new(providers::MemorySecrets::new()),
        );
        let infos = infos(Lib::of(&lib), &env).unwrap();
        assert!(infos.iter().all(|i| i.error.is_none()), "{infos:?}");
        assert_eq!(infos.len(), 4);
        let ai = lookup_of(
            infos.iter().find(|i| i.id == "ai-model").unwrap(),
            &defs,
            &names,
        );
        assert_eq!(
            ai.summary,
            "Sends file names, folders, details read from the files and the first 4,000 characters of text to http://localhost:11434/v1 (on this computer)."
        );
        assert!(ai
            .sends
            .iter()
            .any(|s| s == "Up to 4,000 characters of the file's text"));
    }

    #[test]
    fn bad_drafts_are_refused() {
        let (_dir, lib) = library();
        for (address, model) in [("localhost:11434", "m"), ("http://localhost:1/v1", " ")] {
            let draft = LookupDraft::Llm {
                address: address.into(),
                model: model.into(),
                text_chars: 0,
            };
            assert!(add(Lib::of(&lib), &draft).is_err());
        }
        assert!(read_defs(lib.root()).is_empty());
    }

    #[test]
    fn plain_words() {
        assert_eq!(thousands(4000), "4,000");
        assert_eq!(thousands(12000), "12,000");
        assert_eq!(thousands(999), "999");
        assert!(providers::is_loopback("http://localhost:11434"));
        assert!(providers::is_loopback("http://127.0.0.1:8080"));
        assert!(providers::is_loopback("http://[::1]:8080"));
        assert!(!providers::is_loopback("https://openlibrary.org"));
        // Review P3: one parsed classifier for core and app; a name is not an address.
        assert!(!providers::is_loopback("http://127.0.0.1.example.com/v1"));
        assert_eq!(capitalized("the ISBN"), "The ISBN");
    }
}
