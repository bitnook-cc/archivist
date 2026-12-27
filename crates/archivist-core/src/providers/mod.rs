//! Tag providers (design §7): anything beyond built-in extraction (online databases,
//! LLMs, custom scripts) plugs in through one interface, [`TagProvider`]: a file goes
//! in ([`TagRequest`]), tags come out ([`TagResponse`]).
//!
//! Providers produce *signals*, never decisions. Each tag is stored as a signal with
//! `source = provider:<id>` and flows through the normal resolution and review. A
//! provider's confidence counts fully only when its value names a confirmed or seeded
//! node; otherwise it is capped (`analyze::resolve::PROVIDER_CAP`), so provider output
//! alone never makes a suggestion bulk-acceptable.
//!
//! **Consent (review D1).** Definitions live in `library.toml` (`[providers.<id>]`), but
//! a provider runs only after *this machine* approved it ([`consent`]): approvals are
//! keyed by library id, provider id, the library's folder and
//! [`ProviderInfo::config_hash`], so a changed config (or a copy of the library
//! elsewhere) is unapproved again. `[providers] enabled` is an order and an intent,
//! never permission. API keys and logins live in the OS keychain bound to an endpoint
//! (origin and path, [`secrets`]) and are never sent anywhere else, nor over plain HTTP
//! to another computer. Command providers get the absolute path of the file; HTTP
//! providers get the library-relative path. What the consent text says is sent is
//! generated from the fields a request carries ([`request_fields`]).
//!
//! Listing providers never touches a path outside the library: command arguments are
//! classified by their text ([`config::library_rel`]), and only paths inside the library
//! are resolved and hashed (review P1).
//!
//! Providers never run implicitly: the app calls [`crate::Library::providers_run`]
//! (e.g. "Ask llm-local about 34 unsorted items"), or after a scan when the library
//! asks for it with `[providers] auto = true` **and** this machine turned that on
//! ([`auto`], review P8).

mod comics;
mod comicvine;
mod command;
// The process tree a command runs in; also bounds the PDF render helper (thumbs).
pub(crate) use command::tree;
mod config;
pub mod consent;
mod edit;
mod http;
mod limit;
mod llm;
mod metron;
mod models;
mod openlibrary;
mod run;
pub mod secrets;
mod text;
mod titles;
mod tmdb;

pub use config::{
    printable, Kind as ProviderKind, SendOptions, COMICVINE_ENDPOINT, MAX_TEXT_CHARS,
    MAX_TIMEOUT_SECS, METRON_ENDPOINT, OPENLIBRARY_ENDPOINT, TMDB_ENDPOINT,
};
pub use consent::{root_key, Approval, Approvals};
pub use edit::{add, remove, set_auto, set_enabled, ProviderDraft};
pub use models::{service_models, Model, ModelsError, Service};
pub(crate) use run::run as run_providers;
pub use run::{
    ProviderFailure, ProviderOptions, ProviderPhase, ProviderProgress, ProviderReport,
    ProviderRunStats, ProviderScope, ProviderSink,
};
pub use secrets::{
    is_loopback, key_scope, may_send_key, origin, KeychainSecrets, MemorySecrets, SecretStore,
};

use crate::{library::Library, Error, Result};
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{atomic::AtomicBool, Arc},
};

/// What a provider is asked about one file (sent as JSON to command and HTTP
/// providers).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TagRequest {
    /// Content hash (`b3:…`).
    pub hash: String,
    /// Absolute path for command providers; library-relative (`/`-separated) for HTTP
    /// providers.
    pub path: String,
    /// The file name.
    pub name: String,
    pub media_type: String,
    pub library: LibraryHint,
    /// Built-in signals (folder, file name, embedded metadata).
    pub signals: Vec<RequestSignal>,
    /// The first `send.text_chars` characters of extracted text, when asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// The library a request comes from.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LibraryHint {
    /// Library type (`comics`, `ttrpg`, `books`, `movies`, `tv`, `custom`).
    #[serde(rename = "type")]
    pub kind: String,
    /// Hierarchy levels, outermost first.
    pub levels: Vec<String>,
    /// Known names per level (pruned), so answers reuse them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub known: BTreeMap<String, Vec<String>>,
}

/// One signal in a request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestSignal {
    pub key: String,
    pub value: String,
    pub source: String,
}

/// A provider's answer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TagResponse {
    #[serde(default)]
    pub tags: Vec<Tag>,
    /// Non-hierarchy fields (`title`, `year`, `product`, `series_index`, …).
    #[serde(
        default,
        deserialize_with = "fields_de",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub fields: BTreeMap<String, String>,
    /// A provider's reference to a cover image it can download
    /// ([`TagProvider::cover`]; Open Library: the cover id). Kept with the cached
    /// answer, never a signal; ignored for providers that fetch no covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
}

/// One tag: a value for a node type (a schema level feeds the hierarchy; other types
/// are free tags).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tag {
    #[serde(rename = "type")]
    pub kind: String,
    pub value: String,
    /// The value of the parent level (`"D&D"` for edition `"5e"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// 0..=1 (default 0.5).
    #[serde(default = "default_confidence")]
    pub confidence: f64,
}

fn default_confidence() -> f64 {
    0.5
}

/// Field values may be strings, numbers or booleans in the JSON.
fn fields_de<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, String>, D::Error> {
    let raw: Option<BTreeMap<String, serde_json::Value>> = Option::deserialize(d)?;
    let mut out = BTreeMap::new();
    for (key, value) in raw.unwrap_or_default() {
        let text = match value {
            serde_json::Value::String(s) => s,
            serde_json::Value::Number(n) => n.to_string(),
            serde_json::Value::Bool(b) => b.to_string(),
            serde_json::Value::Null => continue,
            other => {
                return Err(serde::de::Error::custom(format!(
                    "field {key} must be a string or number, not {other}"
                )))
            }
        };
        out.insert(key, text);
    }
    Ok(out)
}

/// Most tags kept from one response.
pub const MAX_TAGS: usize = 100;
/// Longest tag or field value kept (characters).
const MAX_VALUE_CHARS: usize = 300;
/// Start of the message of a request that ran out of time (a run stops asking a
/// provider after a few of these in a row).
pub(crate) const TIMEOUT_MARK: &str = "no answer within";

/// Whether a provider error says a request ran out of time.
pub(crate) fn is_timeout(error: &Error) -> bool {
    let text = error.to_string();
    text.contains(TIMEOUT_MARK) || text.contains("timed out")
}

/// Most fields accepted in one response (review P6).
pub const MAX_FIELDS: usize = 50;
/// Longest tag type or field name accepted (characters).
pub const MAX_KEY_CHARS: usize = 64;

impl TagResponse {
    /// Parse and validate a JSON answer (also used for cached answers).
    pub fn from_json(text: &str) -> Result<TagResponse, String> {
        let response: TagResponse =
            serde_json::from_str(text).map_err(|e| format!("not a TagResponse: {e}"))?;
        response.validated()
    }

    /// Check confidences and shape; trim values, drop empty tags.
    pub fn validated(mut self) -> Result<TagResponse, String> {
        if self.tags.len() > MAX_TAGS {
            return Err(format!(
                "too many tags ({}, at most {MAX_TAGS})",
                self.tags.len()
            ));
        }
        if self.fields.len() > MAX_FIELDS {
            return Err(format!(
                "too many fields ({}, at most {MAX_FIELDS})",
                self.fields.len()
            ));
        }
        let long_key = self
            .tags
            .iter()
            .map(|t| t.kind.as_str())
            .chain(self.fields.keys().map(String::as_str))
            .find(|k| k.trim().chars().count() > MAX_KEY_CHARS);
        if let Some(key) = long_key {
            return Err(format!(
                "the type or field name '{}…' is too long (at most {MAX_KEY_CHARS} characters)",
                key.chars().take(20).collect::<String>()
            ));
        }
        for tag in &mut self.tags {
            if !tag.confidence.is_finite() || !(0.0..=1.0).contains(&tag.confidence) {
                return Err(format!(
                    "confidence of {} '{}' must be between 0 and 1",
                    tag.kind, tag.value
                ));
            }
            tag.kind = tag.kind.trim().to_lowercase();
            tag.value = clip(tag.value.trim());
            tag.parent = tag
                .parent
                .take()
                .map(|p| clip(p.trim()))
                .filter(|p| !p.is_empty());
        }
        self.tags
            .retain(|t| !t.kind.is_empty() && !t.value.is_empty());
        self.fields = std::mem::take(&mut self.fields)
            .into_iter()
            .map(|(k, v)| (k.trim().to_lowercase(), clip(v.trim())))
            .filter(|(k, v)| !k.is_empty() && !v.is_empty())
            .collect();
        // A short token only (an id), else dropped.
        self.cover = self.cover.take().map(|c| c.trim().to_owned()).filter(|c| {
            !c.is_empty()
                && c.len() <= 64
                && c.chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        });
        Ok(self)
    }
}

fn clip(text: &str) -> String {
    text.chars().take(MAX_VALUE_CHARS).collect()
}

/// What the runner should put into a provider's requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Wants {
    /// The absolute path (command providers only, D1); otherwise the relative path.
    pub absolute_path: bool,
    /// Characters of extracted text; 0 = none.
    pub text_chars: usize,
    /// The library's known names.
    pub known: bool,
}

/// What requests of a command or LLM provider contain, from its definition (the
/// providers and the consent text both use this).
pub(crate) fn wants_of(parsed: &config::Parsed) -> Wants {
    Wants {
        absolute_path: parsed.kind == ProviderKind::Command,
        text_chars: parsed.text_chars(),
        known: parsed.def.send.known,
    }
}

/// The fields of a [`TagRequest`] sent with these wants, by their JSON names (nested
/// ones as `library.type`), in the order the consent text lists them (review P7). The
/// request builder fills exactly these; a test checks that every field a request
/// carries is listed here and named by [`field_text`].
pub(crate) fn request_fields(wants: Wants) -> Vec<&'static str> {
    let mut fields = vec![
        "path",
        "name",
        "media_type",
        "signals",
        "hash",
        "library.type",
        "library.levels",
    ];
    if wants.known {
        fields.push("library.known");
    }
    if wants.text_chars > 0 {
        fields.push("text");
    }
    fields
}

/// How the consent text names a request field (`None`: not a field).
pub(crate) fn field_text(field: &str, wants: Wants) -> Option<String> {
    Some(match field {
        "path" if wants.absolute_path => {
            "the file's full path on this computer (the command can read the whole file)".into()
        }
        "path" => "the file's path inside the library".into(),
        "name" => "the file name".into(),
        "media_type" => "its file type".into(),
        "signals" => "what Archivist knows about the file: its folder and file name, \
                      details read from it (title, author, series, …) and your own corrections"
            .into(),
        "hash" => "a fingerprint of the file's content (not the content itself)".into(),
        "library.type" => "the kind of library".into(),
        "library.levels" => "the library's folder levels".into(),
        "library.known" => "names already in this library (for consistent answers)".into(),
        "text" => format!(
            "up to {} characters of the file's text",
            thousands(wants.text_chars)
        ),
        _ => return None,
    })
}

/// The source of what a model said a file is, in the second request to a service. Only in
/// requests, never stored.
pub(crate) const SOURCE_HINT: &str = "model";

/// What a file is one of: the files of one show or comic series need one answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub key: String,
    /// The tag types and fields of a model's answer that hold for all its files.
    pub shared: &'static [&'static str],
}

impl Subject {
    /// A file of its own.
    pub(crate) fn only(req: &TagRequest) -> Subject {
        Subject {
            key: req.hash.clone(),
            shared: &[],
        }
    }
}

/// The value a request's `source` gives `key`.
pub(crate) fn signal<'a>(req: &'a TagRequest, source: &str, key: &str) -> Option<&'a str> {
    req.signals
        .iter()
        .find(|s| s.source == source && s.key == key)
        .map(|s| s.value.trim())
        .filter(|v| !v.is_empty())
}

/// A tag provider (design §7.1).
pub trait TagProvider: Send + Sync {
    /// `openlibrary`, `llm-local`, …
    fn id(&self) -> &str;
    /// Bump to invalidate cached results.
    fn version(&self) -> &str;
    fn accepts(&self, media_type: &str) -> bool;
    fn tag(&self, req: &TagRequest) -> Result<TagResponse>;
    /// [`TagProvider::tag`], giving up early once `cancel` is set (default: the request
    /// runs to its timeout; command providers stop the program).
    fn tag_until(&self, req: &TagRequest, cancel: &AtomicBool) -> Result<TagResponse> {
        let _ = cancel;
        self.tag(req)
    }
    /// What an answer depends on besides the file's content, for the cache key
    /// (review P9). `None` (default): the request itself, without its text (that
    /// follows from the content) and without `library.known`. Providers that use only
    /// part of the request (an ISBN, a series and issue) return just that.
    fn cache_input(&self, req: &TagRequest) -> Option<String> {
        let _ = req;
        None
    }
    /// What a "don't know" depends on besides [`TagProvider::cache_input`]: when it
    /// changes (a provider learned to recognize more), those files are asked about again
    /// and the answers already there stay (default: nothing).
    fn unknown_key(&self, req: &TagRequest) -> String {
        let _ = req;
        String::new()
    }
    /// Whether this is a service that knows what the items of a library with these levels
    /// are (a movie database for movies). Models are asked only about what those don't
    /// know (design §7.3, Running).
    fn identifies(&self, levels: &[String]) -> bool {
        let _ = levels;
        false
    }
    /// What the service would look this file up as, so a model can be asked who it is;
    /// `None`: nothing the service lists (a trailer).
    fn subject(&self, req: &TagRequest) -> Option<Subject> {
        Some(Subject::only(req))
    }
    /// A model that guesses: asked last, and only about what is still unknown.
    fn is_model(&self) -> bool {
        false
    }
    /// Whether [`TagProvider::cover`] can download covers (default: no).
    fn fetches_covers(&self) -> bool {
        false
    }
    /// Download the cover image an answer names (its [`TagResponse::cover`]): the raw
    /// bytes, checked and re-encoded by the caller (`Thumbs::store_online`).
    /// `Ok(None)`: the service has no image for it. Only asked during a look-up run,
    /// for files without a readable cover of their own (design §3, Thumbnails).
    fn cover(&self, reference: &str) -> Result<Option<Vec<u8>>> {
        let _ = reference;
        Ok(None)
    }
    /// What requests should contain (default: relative path, no text, known names).
    fn wants(&self) -> Wants {
        Wants {
            known: true,
            ..Wants::default()
        }
    }
}

/// Where approvals and keys are kept. [`ProviderEnv::system`] is this user's store
/// and the OS keychain; tests pass their own.
#[derive(Clone)]
pub struct ProviderEnv {
    pub approvals: Arc<Approvals>,
    pub secrets: Arc<dyn SecretStore>,
}

impl std::fmt::Debug for ProviderEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderEnv")
            .field("approvals", &self.approvals.path())
            .finish_non_exhaustive()
    }
}

impl ProviderEnv {
    /// This user's approval store and the OS keychain.
    pub fn system() -> Result<ProviderEnv> {
        Ok(ProviderEnv {
            approvals: Arc::new(Approvals::system()?),
            secrets: Arc::new(KeychainSecrets),
        })
    }

    pub fn new(approvals: Approvals, secrets: Arc<dyn SecretStore>) -> ProviderEnv {
        ProviderEnv {
            approvals: Arc::new(approvals),
            secrets,
        }
    }
}

/// What a look-up needs saved in the keychain (for its endpoint's origin).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Credential {
    /// Nothing (commands, Open Library).
    None,
    /// An API key ([`set_key`]): ComicVine; optional for LLM endpoints.
    ApiKey,
    /// A user name and password ([`set_login`]): Metron. A Metron API token saved with
    /// [`set_key`] works too.
    Login,
}

/// A provider defined in `library.toml`, with this machine's consent status and what it
/// does: show this before approving.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProviderInfo {
    pub id: String,
    /// `command`, `llm`, `openlibrary`, or `invalid`.
    pub kind: String,
    /// Listed in `[providers] enabled` (an intent; it runs only when also approved).
    pub enabled: bool,
    /// Approved on this machine for exactly this config.
    pub approved: bool,
    /// Approved before, but the config changed since (asks again).
    pub changed: bool,
    /// Hash of the provider's config table (and, for commands, the scripts it names
    /// inside the library). Pass it back to [`approve`].
    pub config_hash: String,
    /// Command providers: the command line that runs (in an empty temporary folder; the
    /// program as the file that actually runs, `tools/tag` → `tools/tag.exe`).
    pub runs: Option<String>,
    /// HTTP providers: the URL data is sent to.
    pub endpoint: Option<String>,
    /// HTTP providers: the endpoint's origin (scheme, host, port).
    pub origin: Option<String>,
    /// HTTP providers that use a key: what it is saved for and only ever sent to (the
    /// endpoint's origin and path, [`key_scope`]; the keychain account).
    pub key_for: Option<String>,
    /// HTTP providers: the endpoint is on this computer ([`is_loopback`]).
    pub local: bool,
    /// What each request contains, in plain words.
    pub sends: Vec<String>,
    /// One sentence: what runs or where data goes, and what is sent.
    pub summary: String,
    /// An API key (or login) for [`ProviderInfo::origin`] is in the keychain.
    pub has_key: bool,
    /// What it uses from the keychain.
    pub credential: Credential,
    /// It runs only with that credential saved ([`ProviderInfo::has_key`]); without, a
    /// run skips it (`ProviderReport::missing_credential`).
    pub credential_required: bool,
    /// [`Credential::Login`]: the user name saved (never the password).
    pub account: Option<String>,
    /// The definition is invalid (it can be neither approved nor run).
    pub error: Option<String>,
}

/// One provider definition, parsed and hashed.
pub(crate) struct Entry {
    pub id: String,
    pub parsed: Result<config::Parsed, String>,
    pub config_hash: String,
    pub enabled: bool,
    /// The `[providers.<id>]` table (`None` for a built-in listed only in `enabled`).
    pub table: Option<toml::Table>,
}

/// Every provider of the library's `library.toml`: enabled ones in order, then the
/// others by id.
pub(crate) fn entries(root: &Path) -> Result<(config::Section, Vec<Entry>)> {
    let section = config::read_section(root)?;
    let mut ids: Vec<String> = section.enabled.clone();
    ids.extend(
        section
            .tables
            .keys()
            .filter(|id| !section.enabled.contains(id))
            .cloned(),
    );
    let entries = ids
        .into_iter()
        .map(|id| {
            let table = section.tables.get(&id);
            let mut parsed = match &section.error {
                Some(error) => Err(error.clone()),
                None => config::parse(&id, table),
            };
            let config_hash = match config::config_hash(root, &id, table, parsed.as_ref().ok()) {
                Ok(hash) => hash,
                Err(error) => {
                    parsed = Err(error);
                    config::table_hash(&id, table)
                }
            };
            Entry {
                enabled: section.enabled.contains(&id),
                table: table.cloned(),
                id,
                parsed,
                config_hash,
            }
        })
        .collect();
    Ok((section, entries))
}

fn describe(
    library_id: &str,
    root: &Path,
    root_key: &str,
    env: &ProviderEnv,
    entry: &Entry,
) -> Result<ProviderInfo> {
    let approval = env.approvals.get(library_id, &entry.id, root_key)?;
    let approved = approval
        .as_ref()
        .is_some_and(|a| a.config_hash == entry.config_hash);
    let mut info = ProviderInfo {
        id: entry.id.clone(),
        kind: "invalid".into(),
        enabled: entry.enabled,
        approved: approved && entry.parsed.is_ok(),
        changed: !approved && env.approvals.any(library_id, &entry.id)?,
        config_hash: entry.config_hash.clone(),
        runs: None,
        endpoint: None,
        origin: None,
        key_for: None,
        local: false,
        sends: Vec::new(),
        summary: String::new(),
        has_key: false,
        credential: Credential::None,
        credential_required: false,
        account: None,
        error: None,
    };
    let parsed = match &entry.parsed {
        Ok(parsed) => parsed,
        Err(error) => {
            let error = config::printable(error);
            info.summary = format!("{}: invalid definition ({error})", entry.id);
            info.error = Some(error);
            return Ok(info);
        }
    };
    info.kind = parsed.kind.as_str().into();
    (info.credential, info.credential_required) = parsed.kind.credential();
    // What leaves this computer, from the same structure that builds the requests
    // (review P7).
    let mut sends: Vec<String> = match parsed.kind {
        ProviderKind::Command | ProviderKind::Llm => {
            let wants = wants_of(parsed);
            request_fields(wants)
                .into_iter()
                .filter_map(|f| field_text(f, wants))
                .collect()
        }
        ProviderKind::OpenLibrary => vec![openlibrary::SENDS.to_owned()],
        ProviderKind::Metron | ProviderKind::ComicVine => vec![comics::SENDS.to_owned()],
        ProviderKind::Tmdb => vec![tmdb::SENDS.to_owned()],
    };
    if parsed.def.send.page_image {
        sends.push("(page_image is not supported yet and is ignored)".to_owned());
    }
    let model = parsed
        .def
        .model
        .as_deref()
        .map(|m| format!(" (model {})", config::printable(m)))
        .unwrap_or_default();
    info.summary = match parsed.kind {
        ProviderKind::Command => {
            // The program as the file that actually runs (review P2).
            let mut argv = parsed.def.command.clone();
            if let Ok(config::ProgramSpec::Library(rel)) = config::program_spec(root, &argv[0]) {
                if let Ok((runs, _)) = config::library_program(root, &rel) {
                    argv[0] = runs.to_string_lossy().replace('\\', "/");
                }
            }
            let line = config::command_line(&argv);
            let summary = format!(
                "Runs `{line}` for each file, in an empty temporary folder (not the library \
                 folder; the library's location is passed as {}). It receives {}.",
                command::LIBRARY_ENV,
                sends.join(", ")
            );
            info.runs = Some(line);
            summary
        }
        ProviderKind::Llm
        | ProviderKind::OpenLibrary
        | ProviderKind::Metron
        | ProviderKind::ComicVine
        | ProviderKind::Tmdb => {
            let endpoint = parsed.endpoint().unwrap_or_default();
            let origin = secrets::origin(&endpoint)?;
            let scope = secrets::key_scope(&endpoint)?;
            let secret = secrets::key_for(env.secrets.as_ref(), &endpoint)?;
            info.has_key = secret.is_some();
            info.local = secrets::is_loopback(&origin);
            let encrypted = secrets::may_send_key(&endpoint)?;
            let plain = if origin.starts_with("http://") && !info.local {
                " The connection is not encrypted, so no API key is ever sent over it."
            } else {
                ""
            };
            let place = config::printable(&scope);
            let summary = match parsed.kind {
                ProviderKind::Metron | ProviderKind::ComicVine | ProviderKind::Tmdb => {
                    let metron = parsed.kind == ProviderKind::Metron;
                    if metron {
                        info.account = secret
                            .as_deref()
                            .and_then(|s| s.split_once(':'))
                            .map(|(user, _)| config::printable(user));
                    }
                    let (needs, with) = if metron {
                        ("needs your Metron login", "with your Metron login")
                    } else if parsed.kind == ProviderKind::Tmdb {
                        ("needs your TMDB API key", "with your TMDB API key")
                    } else {
                        (
                            "needs your ComicVine API key",
                            "with your ComicVine API key",
                        )
                    };
                    let how = match (info.has_key, encrypted) {
                        (true, _) => with,
                        (false, true) => needs,
                        (false, false) => "it cannot use a login or key over this connection",
                    };
                    let place = place.strip_prefix("https://").unwrap_or(&place);
                    format!("Sends {} to {place} ({how}).{plain}", sends.join(", "))
                }
                _ => {
                    let key = if info.has_key {
                        ", with the API key saved for it"
                    } else {
                        ""
                    };
                    format!("Sends {} to {place}{model}{key}.{plain}", sends.join(", "))
                }
            };
            if parsed.kind.credential().0 != Credential::None {
                info.key_for = Some(scope);
            }
            info.endpoint = Some(config::printable(&endpoint));
            info.origin = Some(origin);
            summary
        }
    };
    info.sends = sends;
    Ok(info)
}

/// The providers of `library` with this machine's consent status (this user's store
/// and keychain).
pub fn configured(library: &Library) -> Result<Vec<ProviderInfo>> {
    configured_in(library, &ProviderEnv::system()?)
}

/// [`configured`] against the given stores.
pub fn configured_in(library: &Library, env: &ProviderEnv) -> Result<Vec<ProviderInfo>> {
    configured_at(library.root(), &library.config().id, env)
}

/// The providers of the library at `root` (id `library_id`, from its `library.toml`)
/// with this machine's consent status. Needs no open [`Library`], so it works while
/// another thread holds one (a scan, a provider run).
pub fn configured_at(
    root: &Path,
    library_id: &str,
    env: &ProviderEnv,
) -> Result<Vec<ProviderInfo>> {
    let (_, entries) = entries(root)?;
    let key = root_key(root);
    entries
        .iter()
        .map(|entry| describe(library_id, root, &key, env, entry))
        .collect()
}

/// Approve provider `id` of `library` on this machine, for the config the user was
/// shown (`config_hash` from [`ProviderInfo`]). Fails with [`Error::Conflict`] when
/// the config changed in the meantime.
pub fn approve(library: &Library, id: &str, config_hash: &str) -> Result<()> {
    approve_in(library, &ProviderEnv::system()?, id, config_hash)
}

/// [`approve`] against the given stores.
pub fn approve_in(library: &Library, env: &ProviderEnv, id: &str, config_hash: &str) -> Result<()> {
    approve_at(library.root(), &library.config().id, env, id, config_hash)
}

/// [`approve`] for the library at `root` with id `library_id` (no open [`Library`]
/// needed).
pub fn approve_at(
    root: &Path,
    library_id: &str,
    env: &ProviderEnv,
    id: &str,
    config_hash: &str,
) -> Result<()> {
    let info = configured_at(root, library_id, env)?
        .into_iter()
        .find(|i| i.id == id)
        .ok_or_else(|| config::unknown(id))?;
    if let Some(error) = &info.error {
        return Err(Error::Provider(format!(
            "provider '{id}' cannot be approved: {error}"
        )));
    }
    if info.config_hash != config_hash {
        return Err(Error::Conflict(format!(
            "the configuration of provider '{id}' changed; review it again before approving"
        )));
    }
    env.approvals.approve(Approval {
        library: library_id.to_owned(),
        provider: id.to_owned(),
        config_hash: config_hash.to_owned(),
        root: root_key(root),
        approved: crate::journal::unix_now(),
        summary: info.summary,
    })
}

/// Withdraw this machine's approval of provider `id`; returns whether there was one.
pub fn revoke(library: &Library, id: &str) -> Result<bool> {
    revoke_in(library, &ProviderEnv::system()?, id)
}

/// [`revoke`] against the given stores.
pub fn revoke_in(library: &Library, env: &ProviderEnv, id: &str) -> Result<bool> {
    revoke_at(&library.config().id, env, id)
}

/// [`revoke`] for the library with id `library_id` (no open [`Library`] needed).
pub fn revoke_at(library_id: &str, env: &ProviderEnv, id: &str) -> Result<bool> {
    env.approvals.revoke(library_id, id)
}

/// Whether approved providers run after a scan of `library` (this user's store): the
/// library asks for it (`[providers] auto = true`) **and** this machine turned it on
/// ([`set_auto_here`], review P8). A synced `library.toml` alone never starts look-ups.
/// The app decides; core never runs providers implicitly.
pub fn auto(library: &Library) -> bool {
    ProviderEnv::system().is_ok_and(|env| auto_at(library.root(), &library.config().id, &env))
}

/// [`auto`] for the library at `root` with id `library_id`, against the given stores.
pub fn auto_at(root: &Path, library_id: &str, env: &ProviderEnv) -> bool {
    config::read_section(root).is_ok_and(|s| s.auto)
        && env
            .approvals
            .auto(library_id, &root_key(root))
            .unwrap_or(false)
}

/// Turn "run the approved providers after each scan" on or off for the library at
/// `root`: in `library.toml` (the library's intent) and in this machine's approval
/// store (the consent that makes it happen here).
pub fn set_auto_here(root: &Path, library_id: &str, env: &ProviderEnv, on: bool) -> Result<()> {
    env.approvals.set_auto(library_id, &root_key(root), on)?;
    edit::set_auto(root, on)
}

/// `4000` → `"4,000"`.
pub(crate) fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The keychain account for a key that is about to be saved for `endpoint`: its
/// [`key_scope`], refused when a key could never be sent there ([`may_send_key`]:
/// plain HTTP to another computer, review P5).
fn writable_scope(endpoint: &str) -> Result<String> {
    if !may_send_key(endpoint)? {
        return Err(Error::Provider(format!(
            "{} is not encrypted (http://); keys are only sent over https, or to this computer",
            config::printable(endpoint)
        )));
    }
    key_scope(endpoint)
}

/// Save the API key for `endpoint` in the OS keychain. It is bound to the endpoint
/// (origin and path, [`key_scope`]) and only ever sent there; refused for plain HTTP to
/// another computer. (ComicVine: `set_key(COMICVINE_ENDPOINT, key)`; a Metron API
/// token: `set_key(METRON_ENDPOINT, token)`.)
pub fn set_key(endpoint: &str, key: &str) -> Result<()> {
    set_key_in(&KeychainSecrets, endpoint, key)
}

/// Save a user name and password for `endpoint` in the OS keychain (one secret,
/// `user:password`, bound to the endpoint and sent only there, as HTTP Basic
/// auth): Metron, `set_login(METRON_ENDPOINT, user, password)`. Removed with
/// [`clear_key`].
pub fn set_login(endpoint: &str, user: &str, password: &str) -> Result<()> {
    set_login_in(&KeychainSecrets, endpoint, user, password)
}

pub fn set_login_in(
    store: &dyn SecretStore,
    endpoint: &str,
    user: &str,
    password: &str,
) -> Result<()> {
    let user = user.trim();
    if user.is_empty() {
        return Err(Error::Provider("the user name is empty".into()));
    }
    if user.contains(':') {
        return Err(Error::Provider("a user name cannot contain ':'".into()));
    }
    if password.is_empty() {
        return Err(Error::Provider("the password is empty".into()));
    }
    store.set(&writable_scope(endpoint)?, &format!("{user}:{password}"))
}

/// Remove the API key of `endpoint` from the OS keychain.
pub fn clear_key(endpoint: &str) -> Result<()> {
    clear_key_in(&KeychainSecrets, endpoint)
}

/// Whether the OS keychain has a key for `endpoint` that may be sent there.
pub fn has_key(endpoint: &str) -> Result<bool> {
    has_key_in(&KeychainSecrets, endpoint)
}

pub fn set_key_in(store: &dyn SecretStore, endpoint: &str, key: &str) -> Result<()> {
    let key = key.trim();
    if key.is_empty() {
        return Err(Error::Provider("the API key is empty".into()));
    }
    store.set(&writable_scope(endpoint)?, key)
}

pub fn clear_key_in(store: &dyn SecretStore, endpoint: &str) -> Result<()> {
    store.delete(&key_scope(endpoint)?)
}

pub fn has_key_in(store: &dyn SecretStore, endpoint: &str) -> Result<bool> {
    Ok(secrets::key_for(store, endpoint)?.is_some())
}

/// Build the runnable provider of an entry. The key is looked up for the endpoint
/// itself only ([`secrets::key_for`]).
pub(crate) fn build(
    root: &Path,
    library_kind: &str,
    levels: &[String],
    env: &ProviderEnv,
    entry: &Entry,
    parsed: &config::Parsed,
) -> Result<Box<dyn TagProvider>> {
    let version = parsed.def.version.clone().unwrap_or_else(|| "1".into());
    Ok(match parsed.kind {
        ProviderKind::Command => Box::new(command::CommandProvider::new(
            &entry.id,
            version,
            root,
            parsed,
            entry.table.clone(),
            &entry.config_hash,
        )),
        ProviderKind::Llm => {
            let endpoint = parsed.endpoint().unwrap_or_default();
            let key = secrets::key_for(env.secrets.as_ref(), &endpoint)?;
            Box::new(llm::LlmProvider::new(
                &entry.id,
                version,
                parsed,
                library_kind,
                levels,
                key,
            )?)
        }
        ProviderKind::OpenLibrary => {
            Box::new(openlibrary::OpenLibrary::new(&entry.id, version, parsed)?)
        }
        ProviderKind::Tmdb => {
            let endpoint = parsed.endpoint().unwrap_or_default();
            let secret = secrets::key_for(env.secrets.as_ref(), &endpoint)?;
            Box::new(tmdb::Tmdb::new(&entry.id, version, parsed, secret)?)
        }
        ProviderKind::Metron | ProviderKind::ComicVine => {
            let endpoint = parsed.endpoint().unwrap_or_default();
            let secret = secrets::key_for(env.secrets.as_ref(), &endpoint)?;
            if parsed.kind == ProviderKind::Metron {
                Box::new(metron::Metron::new(&entry.id, version, parsed, secret)?)
            } else {
                Box::new(comicvine::ComicVine::new(
                    &entry.id, version, parsed, secret,
                )?)
            }
        }
    })
}

/// Why `parsed` cannot run on this computer now, when it needs a credential that is
/// not saved (`None`: it can run).
pub(crate) fn missing_credential(
    env: &ProviderEnv,
    parsed: &config::Parsed,
) -> Result<Option<String>> {
    let (credential, required) = parsed.kind.credential();
    if !required {
        return Ok(None);
    }
    let endpoint = parsed.endpoint().unwrap_or_default();
    if secrets::key_for(env.secrets.as_ref(), &endpoint)?.is_some() {
        return Ok(None);
    }
    let service = match parsed.kind {
        ProviderKind::Metron => "Metron",
        ProviderKind::ComicVine => "ComicVine",
        ProviderKind::Tmdb => "TMDB",
        other => other.as_str(),
    };
    Ok(Some(match credential {
        Credential::Login => format!("needs your {service} login"),
        _ => format!("needs your {service} API key"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands_separators() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(4000), "4,000");
        assert_eq!(thousands(20000), "20,000");
        assert_eq!(thousands(1234567), "1,234,567");
    }

    #[test]
    fn responses_are_validated() {
        let ok = TagResponse::from_json(
            r#"{"tags":[{"type":" Series ","value":" Saga ","confidence":0.9},
                {"type":"genre","value":""}],
               "fields":{"year":2012,"title":"Saga v01","x":null}}"#,
        )
        .unwrap();
        assert_eq!(ok.tags.len(), 1);
        assert_eq!(ok.tags[0].kind, "series");
        assert_eq!(ok.tags[0].value, "Saga");
        assert_eq!(ok.fields["year"], "2012");
        assert!(!ok.fields.contains_key("x"));
        assert!(
            TagResponse::from_json(r#"{"tags":[{"type":"a","value":"b","confidence":95}]}"#)
                .is_err()
        );
        assert!(TagResponse::from_json("not json").is_err());
        assert!(TagResponse::from_json(r#"{"tags":"x"}"#).is_err());
        assert_eq!(
            TagResponse::from_json("{}").unwrap(),
            TagResponse::default()
        );
    }
}
