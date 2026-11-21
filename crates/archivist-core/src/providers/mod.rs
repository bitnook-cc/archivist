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
//! keyed by library id, provider id and [`ProviderInfo::config_hash`], so a changed
//! config is unapproved again. `[providers] enabled` is an order and an intent, never
//! permission. API keys and logins live in the OS keychain bound to an endpoint origin
//! ([`secrets`]) and are never sent anywhere else. Command providers get the absolute
//! path of the file; HTTP providers get the library-relative path.
//!
//! Providers never run implicitly: the app calls [`crate::Library::providers_run`]
//! (e.g. "Ask llm-local about 34 unsorted items"), or after a scan when the library
//! opted in with `[providers] auto = true` ([`auto`]).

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
mod openlibrary;
mod run;
pub mod secrets;
mod text;

pub use config::{
    Kind as ProviderKind, SendOptions, COMICVINE_ENDPOINT, MAX_TEXT_CHARS, METRON_ENDPOINT,
    OPENLIBRARY_ENDPOINT,
};
pub use consent::{Approval, Approvals};
pub use edit::{add, remove, set_auto, set_enabled, ProviderDraft};
pub(crate) use run::run as run_providers;
pub use run::{
    ProviderFailure, ProviderPhase, ProviderProgress, ProviderReport, ProviderRunStats,
    ProviderScope, ProviderSink,
};
pub use secrets::{origin, KeychainSecrets, MemorySecrets, SecretStore};

use crate::{library::Library, Error, Result};
use serde::{Deserialize, Deserializer, Serialize};
use std::{collections::BTreeMap, path::Path, sync::Arc};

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
    /// Library type (`comics`, `ttrpg`, `books`, `custom`).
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

/// A tag provider (design §7.1).
pub trait TagProvider: Send + Sync {
    /// `openlibrary`, `llm-local`, …
    fn id(&self) -> &str;
    /// Bump to invalidate cached results.
    fn version(&self) -> &str;
    fn accepts(&self, media_type: &str) -> bool;
    fn tag(&self, req: &TagRequest) -> Result<TagResponse>;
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
    /// Command providers: the command line that runs (in the library folder).
    pub runs: Option<String>,
    /// HTTP providers: the URL data is sent to.
    pub endpoint: Option<String>,
    /// HTTP providers: the endpoint's origin (the keychain account of its key).
    pub origin: Option<String>,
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

fn describe(library_id: &str, env: &ProviderEnv, entry: &Entry) -> Result<ProviderInfo> {
    let approval = env.approvals.get(library_id, &entry.id)?;
    let approved = approval
        .as_ref()
        .is_some_and(|a| a.config_hash == entry.config_hash);
    let mut info = ProviderInfo {
        id: entry.id.clone(),
        kind: "invalid".into(),
        enabled: entry.enabled,
        approved: approved && entry.parsed.is_ok(),
        changed: approval.is_some() && !approved,
        config_hash: entry.config_hash.clone(),
        runs: None,
        endpoint: None,
        origin: None,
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
            info.summary = format!("{}: invalid definition ({error})", entry.id);
            info.error = Some(error.clone());
            return Ok(info);
        }
    };
    info.kind = parsed.kind.as_str().into();
    (info.credential, info.credential_required) = parsed.kind.credential();
    let text = parsed.text_chars();
    let mut sends = Vec::new();
    match parsed.kind {
        ProviderKind::Command => {
            sends.push(
                "the file's full path on this computer (the command can read the whole file)"
                    .to_owned(),
            );
            sends.push("its file name, folder and extracted metadata".to_owned());
        }
        ProviderKind::Llm => {
            sends.push("the file name and its path inside the library".to_owned());
            sends.push("extracted metadata (title, author, series, …)".to_owned());
        }
        ProviderKind::OpenLibrary => {
            sends.push("the ISBN of books that have one".to_owned());
        }
        ProviderKind::Metron | ProviderKind::ComicVine => {
            sends.push("series name, issue number, year and publisher".to_owned());
        }
    }
    if text > 0 {
        sends.push(format!(
            "up to {} characters of the file's text",
            thousands(text)
        ));
    }
    // Built-ins that look up an ISBN or a series never send known names (they only
    // pick the spelling of an answer on this computer).
    let sends_known = !matches!(
        parsed.kind,
        ProviderKind::OpenLibrary | ProviderKind::Metron | ProviderKind::ComicVine
    );
    if sends_known && parsed.def.send.known {
        sends.push("names already in this library (for consistent answers)".to_owned());
    }
    if parsed.def.send.page_image {
        sends.push("(page_image is not supported yet and is ignored)".to_owned());
    }
    info.summary = match parsed.kind {
        ProviderKind::Command => {
            let line = config::command_line(&parsed.def.command);
            let summary = format!(
                "Runs `{line}` in the library folder for each file. It receives {}.",
                sends.join(", ")
            );
            info.runs = Some(line);
            summary
        }
        ProviderKind::Llm | ProviderKind::OpenLibrary => {
            let endpoint = parsed.endpoint().unwrap_or_default();
            let origin = secrets::origin(&endpoint)?;
            info.has_key = env.secrets.get(&origin)?.is_some();
            let model = parsed
                .def
                .model
                .as_deref()
                .map(|m| format!(" (model {m})"))
                .unwrap_or_default();
            let key = if info.has_key {
                ", with the API key saved for it"
            } else {
                ""
            };
            let summary = format!("Sends {} to {origin}{model}{key}.", sends.join(", "));
            info.endpoint = Some(endpoint);
            info.origin = Some(origin);
            summary
        }
        ProviderKind::Metron | ProviderKind::ComicVine => {
            let endpoint = parsed.endpoint().unwrap_or_default();
            let origin = secrets::origin(&endpoint)?;
            let secret = env.secrets.get(&origin)?;
            info.has_key = secret.is_some();
            let metron = parsed.kind == ProviderKind::Metron;
            if metron {
                info.account = secret
                    .as_deref()
                    .and_then(|s| s.split_once(':'))
                    .map(|(user, _)| user.to_owned());
            }
            let (needs, with) = if metron {
                ("needs your Metron login", "with your Metron login")
            } else {
                (
                    "needs your ComicVine API key",
                    "with your ComicVine API key",
                )
            };
            let host = origin.split_once("://").map_or(origin.as_str(), |(_, h)| h);
            let summary = format!(
                "Sends {} to {host} ({}).",
                sends.join(", "),
                if info.has_key { with } else { needs }
            );
            info.endpoint = Some(endpoint);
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
    entries
        .iter()
        .map(|entry| describe(library_id, env, entry))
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

/// Whether the library asks for approved providers to run after a scan
/// (`[providers] auto = true`; default false). The app decides; core never runs
/// providers implicitly.
pub fn auto(library: &Library) -> bool {
    auto_at(library.root())
}

/// [`auto`] for the library at `root` (no open [`Library`] needed).
pub fn auto_at(root: &Path) -> bool {
    config::read_section(root).is_ok_and(|s| s.auto)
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

/// Save the API key for `endpoint` in the OS keychain. It is bound to the endpoint's
/// origin and only ever sent there. (ComicVine: `set_key(COMICVINE_ENDPOINT, key)`;
/// a Metron API token: `set_key(METRON_ENDPOINT, token)`.)
pub fn set_key(endpoint: &str, key: &str) -> Result<()> {
    set_key_in(&KeychainSecrets, endpoint, key)
}

/// Save a user name and password for `endpoint` in the OS keychain (one secret,
/// `user:password`, bound to the endpoint's origin and sent only there, as HTTP Basic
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
    store.set(&origin(endpoint)?, &format!("{user}:{password}"))
}

/// Remove the API key of `endpoint`'s origin from the OS keychain.
pub fn clear_key(endpoint: &str) -> Result<()> {
    clear_key_in(&KeychainSecrets, endpoint)
}

/// Whether the OS keychain has a key for `endpoint`'s origin.
pub fn has_key(endpoint: &str) -> Result<bool> {
    has_key_in(&KeychainSecrets, endpoint)
}

pub fn set_key_in(store: &dyn SecretStore, endpoint: &str, key: &str) -> Result<()> {
    let key = key.trim();
    if key.is_empty() {
        return Err(Error::Provider("the API key is empty".into()));
    }
    store.set(&origin(endpoint)?, key)
}

pub fn clear_key_in(store: &dyn SecretStore, endpoint: &str) -> Result<()> {
    store.delete(&origin(endpoint)?)
}

pub fn has_key_in(store: &dyn SecretStore, endpoint: &str) -> Result<bool> {
    Ok(store.get(&origin(endpoint)?)?.is_some())
}

/// Build the runnable provider of an entry. The key is looked up for the endpoint's
/// own origin only.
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
            let key = env.secrets.get(&origin(&endpoint)?)?;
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
        ProviderKind::Metron | ProviderKind::ComicVine => {
            let endpoint = parsed.endpoint().unwrap_or_default();
            let secret = env.secrets.get(&origin(&endpoint)?)?;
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
    if env.secrets.get(&origin(&endpoint)?)?.is_some() {
        return Ok(None);
    }
    let service = match parsed.kind {
        ProviderKind::Metron => "Metron",
        ProviderKind::ComicVine => "ComicVine",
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
