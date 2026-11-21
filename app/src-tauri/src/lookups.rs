//! Look-ups: the app side of tag providers (design §7, review D1).
//!
//! "Look-up" is the word the UI uses for a provider: something Archivist can ask about
//! a file (Open Library, an AI model, a script). Definitions live in `library.toml`
//! (`[providers]`); a look-up runs only after *this computer* allowed it (the core's
//! approval store, keyed by library, provider and config hash). This module
//!
//! - lists the look-ups with plain-language summaries and status ([`describe`]),
//! - edits `[providers]` in `library.toml` for the two common cases (an AI model, Open
//!   Library), the enabled list and the `auto` switch, keeping comments and unknown
//!   keys (`toml_edit`; the core has no writer for `[providers]`),
//! - runs the allowed look-ups on a background thread with `providers://progress`
//!   events ([`spawn`]), started by `providers_run` or after a scan when
//!   `[providers] auto = true`.
//!
//! API keys go straight from the command to the system keychain; they are never sent
//! back to the webview.

use crate::{
    dto::{Lookup, LookupDraft, LookupFailure, LookupProgress, LookupResult},
    state::lock,
};
use archivist_core::{
    library::CONFIG_FILE,
    providers::{self, MAX_TEXT_CHARS},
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
use toml_edit::{value, Array, DocumentMut, InlineTable, Item, Table};

pub const PROGRESS_EVENT: &str = "providers://progress";
/// Everything that changes the library waits while a look-up run holds it.
pub const LOOKING_UP: &str =
    "Archivist is checking your items with a look-up. You can do this as soon as it's done.";
/// `providers_run` while a scan runs.
pub const SCANNING: &str =
    "Archivist is still looking through your files. You can ask as soon as it's done.";
pub const NONE_READY: &str =
    "No look-up is allowed on this computer yet. You can allow one in Settings › Look-ups.";
const CHANGED: &str =
    "This look-up was changed since you looked at it. Please check it again before allowing it.";
const GONE: &str = "That look-up isn't in this library any more. Try refreshing.";
const ADDRESS_CHANGED: &str =
    "The address of this look-up changed. Please check it again before saving a key.";
const MALFORMED: &str =
    "The look-up settings in this library's settings file can't be changed here. Please fix them in .archivist/library.toml.";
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

    /// The kind of look-up `id` (`openlibrary` may be enabled without a table).
    fn kind(&self, id: &str) -> &str {
        match self.tables.get(id).and_then(|d| d.kind.as_deref()) {
            Some(kind) => kind,
            None if id == "openlibrary" => "openlibrary",
            None => "",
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

/// Look-up id → (kind, plain name).
pub type Names = HashMap<String, (String, String)>;

/// Plain names: "Open Library", "Your AI model" (or "AI model “x”" when there are
/// several), "Your script “tag”".
pub fn names(defs: &Defs) -> Names {
    let ids = defs.ids();
    let models = ids.iter().filter(|id| defs.kind(id) == "llm").count();
    ids.iter()
        .map(|id| {
            let kind = defs.kind(id).to_owned();
            let name = match kind.as_str() {
                "openlibrary" => "Open Library".to_owned(),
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
    Lookup {
        id: info.id.clone(),
        kind: info.kind.clone(),
        name: name_of(names, &info.id),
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
        uses_key: info.kind == "llm",
        has_key: info.has_key,
        enabled: info.enabled,
        ready: info.approved && info.enabled && info.error.is_none(),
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

fn infos(library: &Library, env: &ProviderEnv) -> Res<Vec<ProviderInfo>> {
    providers::configured_in(library, env).map_err(core_err)
}

/// The library's look-ups with this computer's status. Touches neither the approval
/// store nor the keychain when the library defines none.
pub fn describe<R: Runtime>(app: &AppHandle<R>, library: &Library) -> Res<Vec<Lookup>> {
    let defs = read_defs(library.root());
    if defs.is_empty() {
        return Ok(Vec::new());
    }
    let env = env(app)?;
    let names = names(&defs);
    Ok(infos(library, &env)?
        .iter()
        .map(|i| lookup_of(i, &defs, &names))
        .collect())
}

/// How many look-ups would run when asked (allowed here, enabled, valid).
pub fn ready_count<R: Runtime>(app: &AppHandle<R>, library: &Library) -> Res<usize> {
    Ok(describe(app, library)?.iter().filter(|l| l.ready).count())
}

/// After a scan: whether the library asks for its allowed look-ups to run.
pub fn wants_auto<R: Runtime>(app: &AppHandle<R>, library: &Library) -> bool {
    let defs = read_defs(library.root());
    defs.auto && !defs.is_empty() && ready_count(app, library).unwrap_or(0) > 0
}

fn find(library: &Library, env: &ProviderEnv, id: &str) -> Res<ProviderInfo> {
    infos(library, env)?
        .into_iter()
        .find(|i| i.id == id)
        .ok_or_else(|| GONE.to_owned())
}

// ---- Actions ------------------------------------------------------------------------

/// Allow look-up `id` on this computer for the definition the user was shown
/// (`config_hash`), and make sure it is enabled.
pub fn allow<R: Runtime>(
    app: &AppHandle<R>,
    library: &Library,
    id: &str,
    config_hash: &str,
) -> Res<()> {
    let env = env(app)?;
    find(library, &env, id)?;
    providers::approve_in(library, &env, id, config_hash).map_err(core_err)?;
    edit_config(library.root(), |section| {
        let enabled = enabled_mut(section)?;
        if !enabled.iter().any(|v| v.as_str() == Some(id)) {
            enabled.push(id);
        }
        Ok(())
    })
}

pub fn revoke<R: Runtime>(app: &AppHandle<R>, library: &Library, id: &str) -> Res<()> {
    let env = env(app)?;
    providers::revoke_in(library, &env, id)
        .map(drop)
        .map_err(core_err)
}

/// The address of look-up `id`, checked against the origin the user was shown.
fn key_endpoint(library: &Library, env: &ProviderEnv, id: &str, origin: &str) -> Res<String> {
    let info = find(library, env, id)?;
    if info.kind != "llm" {
        return Err("This look-up doesn't use a key.".into());
    }
    match (&info.endpoint, &info.origin) {
        (Some(endpoint), Some(current)) if current == origin => Ok(endpoint.clone()),
        _ => Err(ADDRESS_CHANGED.into()),
    }
}

fn key_err(e: archivist_core::Error) -> String {
    format!("The key couldn't be saved in this computer's keychain ({e}).")
}

pub fn set_key<R: Runtime>(
    app: &AppHandle<R>,
    library: &Library,
    id: &str,
    origin: &str,
    key: &str,
) -> Res<()> {
    if key.trim().is_empty() {
        return Err("Please paste the key first.".into());
    }
    let env = env(app)?;
    let endpoint = key_endpoint(library, &env, id, origin)?;
    providers::set_key_in(env.secrets.as_ref(), &endpoint, key).map_err(key_err)
}

pub fn clear_key<R: Runtime>(
    app: &AppHandle<R>,
    library: &Library,
    id: &str,
    origin: &str,
) -> Res<()> {
    let env = env(app)?;
    let endpoint = key_endpoint(library, &env, id, origin)?;
    providers::clear_key_in(env.secrets.as_ref(), &endpoint)
        .map_err(|e| format!("The key couldn't be removed from this computer's keychain ({e})."))
}

/// Add a look-up to `library.toml` (enabled, not allowed yet). Returns its id.
pub fn add(library: &Library, draft: &LookupDraft) -> Res<String> {
    edit_config(library.root(), |section| match draft {
        LookupDraft::Openlibrary => {
            let id = "openlibrary";
            if !section.contains_key(id) {
                let mut table = Table::new();
                table["kind"] = value("openlibrary");
                section.insert(id, Item::Table(table));
            }
            let enabled = enabled_mut(section)?;
            if !enabled.iter().any(|v| v.as_str() == Some(id)) {
                enabled.push(id);
            }
            Ok(id.to_owned())
        }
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
            let id = unique_id(section, "ai-model");
            let mut table = Table::new();
            table["kind"] = value("llm");
            table["endpoint"] = value(address);
            table["model"] = value(model);
            let chars = (*text_chars).min(MAX_TEXT_CHARS);
            if chars > 0 {
                let mut send = InlineTable::new();
                send.insert("text_chars", (chars as i64).into());
                table["send"] = value(send);
            }
            section.insert(&id, Item::Table(table));
            enabled_mut(section)?.push(id.as_str());
            Ok(id)
        }
    })
}

/// Remove look-up `id` from `library.toml` and withdraw this computer's permission.
pub fn remove<R: Runtime>(app: &AppHandle<R>, library: &Library, id: &str) -> Res<()> {
    edit_config(library.root(), |section| {
        let had = section.remove(id).is_some();
        let enabled = enabled_mut(section)?;
        let listed = enabled.iter().any(|v| v.as_str() == Some(id));
        enabled.retain(|v| v.as_str() != Some(id));
        if had || listed {
            Ok(())
        } else {
            Err(GONE.to_owned())
        }
    })?;
    // Only when the library has look-ups left or had this one (it did): never fails
    // the removal itself.
    if let Ok(env) = env(app) {
        let _ = providers::revoke_in(library, &env, id);
    }
    Ok(())
}

/// `[providers] auto`.
pub fn set_auto(library: &Library, auto: bool) -> Res<()> {
    edit_config(library.root(), |section| {
        section.insert("auto", value(auto));
        Ok(())
    })
}

fn unique_id(section: &Table, base: &str) -> String {
    let taken = |id: &str| {
        section.contains_key(id)
            || section
                .get("enabled")
                .and_then(Item::as_array)
                .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(id)))
    };
    let mut id = base.to_owned();
    let mut n = 2;
    while taken(&id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

fn enabled_mut(section: &mut Table) -> Res<&mut Array> {
    if !section.contains_key("enabled") {
        section.insert("enabled", value(Array::new()));
    }
    section
        .get_mut("enabled")
        .and_then(Item::as_array_mut)
        .ok_or_else(|| MALFORMED.to_owned())
}

/// Change `[providers]` of the library's `library.toml` in place, keeping comments,
/// formatting and keys Archivist doesn't know; written atomically.
fn edit_config<T>(root: &Path, f: impl FnOnce(&mut Table) -> Res<T>) -> Res<T> {
    let path = config_path(root);
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("Couldn't read the library settings ({e})."))?;
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e| format!("The library settings file can't be read ({e})."))?;
    if !doc.contains_key("providers") {
        doc.insert("providers", Item::Table(Table::new()));
    }
    let section = doc
        .get_mut("providers")
        .and_then(Item::as_table_mut)
        .ok_or_else(|| MALFORMED.to_owned())?;
    let out = f(section)?;
    let text = doc.to_string();
    // Never write what can't be read back.
    text.parse::<DocumentMut>()
        .map_err(|_| "The library settings couldn't be changed.".to_owned())?;
    write_atomic(&path, text.as_bytes())
        .map_err(|e| format!("Couldn't save the library settings ({e})."))?;
    Ok(out)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("toml.tmp");
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

// ---- Running ------------------------------------------------------------------------

/// The look-up run of an open library (at most one at a time), and the last listing
/// (shown while the library is busy).
#[derive(Default)]
pub struct LookupTask {
    running: AtomicBool,
    cancel: AtomicBool,
    /// Set when the library is closed or replaced: no further events.
    detached: AtomicBool,
    last: Mutex<Option<LookupProgress>>,
    listing: Mutex<Option<Vec<Lookup>>>,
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

    pub fn listing(&self) -> Option<Vec<Lookup>> {
        lock(&self.listing).clone()
    }

    pub fn remember(&self, list: &[Lookup]) {
        *lock(&self.listing) = Some(list.to_vec());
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
            &lib,
            &LookupDraft::Llm {
                address: " http://localhost:11434/v1 ".into(),
                model: "qwen2.5:14b".into(),
                text_chars: 4000,
            },
        )
        .unwrap();
        assert_eq!(id, "ai-model");
        assert_eq!(add(&lib, &LookupDraft::Openlibrary).unwrap(), "openlibrary");
        assert_eq!(add(&lib, &LookupDraft::Openlibrary).unwrap(), "openlibrary");
        let again = add(
            &lib,
            &LookupDraft::Llm {
                address: "https://api.example.com/v1".into(),
                model: "big".into(),
                text_chars: 0,
            },
        )
        .unwrap();
        assert_eq!(again, "ai-model-2");
        set_auto(&lib, true).unwrap();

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
        drop(lib);
        let lib = Library::open(dir.path()).unwrap();
        let env = ProviderEnv::new(
            providers::Approvals::at(dir.path().join("approvals.json")),
            Arc::new(providers::MemorySecrets::new()),
        );
        let infos = providers::configured_in(&lib, &env).unwrap();
        assert!(infos.iter().all(|i| i.error.is_none()), "{infos:?}");
        assert_eq!(infos.len(), 4);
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
            assert!(add(&lib, &draft).is_err());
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
