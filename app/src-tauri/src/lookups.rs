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
    dto::{Lookup, LookupDraft, LookupFailure, LookupProgress, LookupResult, LookupSkipped},
    state::lock,
};
use archivist_core::{
    library::CONFIG_FILE,
    providers::{self, Credential, ProviderDraft, MAX_TEXT_CHARS},
    Library, ProviderEnv, ProviderInfo, ProviderPhase, ProviderProgress, ProviderReport,
    ProviderScope, META_DIR,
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
const BUILT_INS: [&str; 3] = ["openlibrary", "metron", "comicvine"];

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

/// Whether an origin (`http://localhost:11434`) is on this computer.
fn is_local(origin: &str) -> bool {
    let rest = origin.split_once("://").map_or(origin, |(_, r)| r);
    let host = if let Some(v6) = rest.strip_prefix('[') {
        v6.split(']').next().unwrap_or_default()
    } else {
        rest.split([':', '/']).next().unwrap_or_default()
    };
    host.eq_ignore_ascii_case("localhost") || host == "::1" || host.starts_with("127.")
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
    let local = origin.as_deref().is_some_and(is_local);
    let place = origin
        .as_deref()
        .map(|o| {
            if local {
                format!("{o} (on this computer)")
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
            format!("Sends file names{text} to {place}.")
        }
        (None, "openlibrary") => format!("Looks up books by their ISBN at {place}."),
        (None, "command") => format!(
            "Runs {} in this library’s folder.",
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

/// After a scan: whether the library asks for its allowed look-ups to run.
pub fn wants_auto<R: Runtime>(app: &AppHandle<R>, lib: Lib) -> bool {
    let defs = read_defs(lib.root);
    defs.auto && !defs.is_empty() && ready_count(app, lib).unwrap_or(0) > 0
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

/// Allow look-up `id` on this computer for the definition the user was shown
/// (`config_hash`), and make sure it is enabled.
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

/// Look-up `id` and its address, checked against the origin the user was shown (a key
/// or login is only ever saved for, and sent to, that origin).
fn key_endpoint(
    lib: Lib,
    env: &ProviderEnv,
    id: &str,
    origin: &str,
) -> Res<(ProviderInfo, String)> {
    let info = find(lib, env, id)?;
    if info.credential == Credential::None {
        return Err("This look-up doesn't use a key.".into());
    }
    match (info.endpoint.clone(), &info.origin) {
        (Some(endpoint), Some(current)) if current == origin => Ok((info, endpoint)),
        _ => Err(ADDRESS_CHANGED.into()),
    }
}

fn key_err(e: archivist_core::Error) -> String {
    format!("The key couldn't be saved in this computer's keychain ({e}).")
}

/// Save an API key (AI models, ComicVine) or a Metron API token.
pub fn set_key<R: Runtime>(
    app: &AppHandle<R>,
    lib: Lib,
    id: &str,
    origin: &str,
    key: &str,
) -> Res<()> {
    let key = key.trim();
    if key.is_empty() {
        return Err("Please paste the key first.".into());
    }
    let env = env(app)?;
    let (info, endpoint) = key_endpoint(lib, &env, id, origin)?;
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
    origin: &str,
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
    let (info, endpoint) = key_endpoint(lib, &env, id, origin)?;
    if info.credential != Credential::Login {
        return Err("This look-up uses an API key, not a login.".into());
    }
    providers::set_login_in(env.secrets.as_ref(), &endpoint, user, password)
        .map_err(|e| format!("The login couldn't be saved in this computer's keychain ({e})."))
}

/// Remove the saved key or login.
pub fn clear_key<R: Runtime>(app: &AppHandle<R>, lib: Lib, id: &str, origin: &str) -> Res<()> {
    let env = env(app)?;
    let (_, endpoint) = key_endpoint(lib, &env, id, origin)?;
    providers::clear_key_in(env.secrets.as_ref(), &endpoint)
        .map_err(|e| format!("The key couldn't be removed from this computer's keychain ({e})."))
}

/// The pages the app may open in the system browser (nothing else: the webview names
/// one, never a URL).
pub fn service_page(page: &str) -> Res<&'static str> {
    match page {
        "metron-signup" => Ok("https://metron.cloud/accounts/signup/"),
        "comicvine-api" => Ok("https://comicvine.gamespot.com/api/"),
        _ => Err("That page can't be opened from here.".into()),
    }
}

/// Add a look-up to `library.toml` (enabled, not allowed yet). Returns its id.
pub fn add(lib: Lib, draft: &LookupDraft) -> Res<String> {
    let draft = match draft {
        LookupDraft::Openlibrary => ProviderDraft::OpenLibrary,
        LookupDraft::Metron => ProviderDraft::Metron,
        LookupDraft::Comicvine => ProviderDraft::ComicVine,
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

/// `[providers] auto`.
pub fn set_auto(lib: Lib, auto: bool) -> Res<()> {
    providers::set_auto(lib.root, auto).map_err(edit_err)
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
        let sink = |p: ProviderProgress| throttle.progress(p, &names);
        let report = library
            .providers_run_with(&env, scope, &sink, &task.cancel)
            .map_err(|e| format!("The look-up stopped because of an error ({e})."))?;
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
        set_auto(Lib::of(&lib), true).unwrap();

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
            "Sends file names and the first 4,000 characters of text to http://localhost:11434 (on this computer)."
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
        assert!(is_local("http://localhost:11434"));
        assert!(is_local("http://127.0.0.1:8080"));
        assert!(is_local("http://[::1]:8080"));
        assert!(!is_local("https://openlibrary.org"));
        assert_eq!(capitalized("the ISBN"), "The ISBN");
    }
}
