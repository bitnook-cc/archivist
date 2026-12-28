//! The `[providers]` section of `library.toml` and the config hash approvals and the
//! cache are keyed by.
//!
//! The section is read straight from the file every time (not from
//! [`crate::LibraryConfig`]), so what is checked against an approval is exactly what
//! runs.

use super::secrets;
use crate::{
    library::{CONFIG_FILE, META_DIR},
    Error, Result,
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    io::Read as _,
    path::{Path, PathBuf},
};

/// Default endpoint of the built-in Open Library provider.
pub const OPENLIBRARY_ENDPOINT: &str = "https://openlibrary.org";
/// Default endpoint of the built-in Metron look-up (its login is saved for this origin).
pub const METRON_ENDPOINT: &str = "https://metron.cloud";
/// Default endpoint of the built-in ComicVine look-up (its API key is saved for this
/// origin).
pub const COMICVINE_ENDPOINT: &str = "https://comicvine.gamespot.com";
/// Default endpoint of the built-in TMDB look-up (its API key is saved for this origin).
pub const TMDB_ENDPOINT: &str = "https://api.themoviedb.org";
/// Ids that name a built-in provider, usable in `enabled` without a table.
pub(crate) const BUILT_IN: &[&str] = &["openlibrary", "metron", "comicvine", "tmdb"];

/// `[providers]`: definitions, the enabled order and the auto flag.
#[derive(Debug, Clone, Default)]
pub(crate) struct Section {
    /// `enabled = [...]`, in order (an *intent*, never permission).
    pub enabled: Vec<String>,
    /// `auto = true`: run approved providers after a scan (the app decides).
    pub auto: bool,
    /// Provider id → its raw table (missing for a built-in listed only in `enabled`).
    pub tables: BTreeMap<String, toml::Table>,
    /// The section itself is malformed.
    pub error: Option<String>,
}

/// What a provider sends besides the file name, relative path and metadata.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct SendOptions {
    /// Characters of extracted text to include (PDFs: the first pages); 0 = none.
    pub text_chars: usize,
    /// A rendered first page (not supported yet; ignored).
    pub page_image: bool,
    /// Include the library's known names per level, so answers reuse them.
    pub known: bool,
}

impl Default for SendOptions {
    fn default() -> Self {
        SendOptions {
            text_chars: 0,
            page_image: false,
            known: true,
        }
    }
}

/// Longest timeout honoured, seconds (review P9: one file can no longer hold a run for
/// an hour).
pub const MAX_TIMEOUT_SECS: u64 = 600;

/// Largest `send.text_chars` honoured.
pub const MAX_TEXT_CHARS: usize = 20_000;

/// One `[providers.<id>]` table.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Def {
    pub kind: Option<String>,
    /// Command providers: argv, no shell.
    pub command: Vec<String>,
    /// LLM / HTTP providers.
    pub endpoint: Option<String>,
    pub model: Option<String>,
    /// LLM: system prompt replacing the built-in one (`{type}`, `{levels}` expand).
    pub prompt: Option<String>,
    /// LLM: the request format, `openai` (chat completions) or `anthropic` (Claude's
    /// Messages API). Default: `anthropic` for `api.anthropic.com`, else `openai`.
    pub api: Option<String>,
    /// LLM: ask for `response_format: json_object` (default true).
    pub json_mode: Option<bool>,
    pub send: SendOptions,
    /// Seconds per file.
    pub timeout: Option<u64>,
    /// Files asked at the same time.
    pub concurrency: Option<usize>,
    /// Only files of these media types (default: all).
    pub media_types: Vec<String>,
    /// Bump to drop cached answers.
    pub version: Option<String>,
    /// Command providers: more library files or folders the command loads (modules,
    /// helpers), library-relative; part of the config hash.
    pub files: Vec<String>,
    /// ComicVine: also read the issue's own page (characters, story arcs, teams,
    /// concepts, credits): one more request per issue, to a resource with its own
    /// hourly allowance. Default true.
    pub details: Option<bool>,
}

/// Provider kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Command,
    Llm,
    OpenLibrary,
    Metron,
    ComicVine,
    Tmdb,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Command => "command",
            Kind::Llm => "llm",
            Kind::OpenLibrary => "openlibrary",
            Kind::Metron => "metron",
            Kind::ComicVine => "comicvine",
            Kind::Tmdb => "tmdb",
        }
    }

    /// The built-in kind a provider id stands for when its table names no kind.
    fn built_in(id: &str) -> Option<Kind> {
        match id {
            "openlibrary" => Some(Kind::OpenLibrary),
            "metron" => Some(Kind::Metron),
            "comicvine" => Some(Kind::ComicVine),
            "tmdb" => Some(Kind::Tmdb),
            _ => None,
        }
    }

    /// The built-in endpoint of an online look-up.
    fn default_endpoint(self) -> Option<&'static str> {
        match self {
            Kind::OpenLibrary => Some(OPENLIBRARY_ENDPOINT),
            Kind::Metron => Some(METRON_ENDPOINT),
            Kind::ComicVine => Some(COMICVINE_ENDPOINT),
            Kind::Tmdb => Some(TMDB_ENDPOINT),
            Kind::Command | Kind::Llm => None,
        }
    }

    /// What it needs saved in the keychain (for its endpoint's origin), and whether it
    /// runs without.
    pub fn credential(self) -> (super::Credential, bool) {
        use super::Credential;
        match self {
            Kind::Command | Kind::OpenLibrary => (Credential::None, false),
            Kind::Llm => (Credential::ApiKey, false),
            Kind::Metron => (Credential::Login, true),
            Kind::ComicVine | Kind::Tmdb => (Credential::ApiKey, true),
        }
    }

    /// The built-ins that only send the item's metadata to a fixed service.
    pub fn is_comic_db(self) -> bool {
        matches!(self, Kind::Metron | Kind::ComicVine)
    }
}

/// A parsed, validated definition.
#[derive(Debug, Clone)]
pub(crate) struct Parsed {
    pub kind: Kind,
    pub def: Def,
}

impl Parsed {
    pub fn endpoint(&self) -> Option<String> {
        match self.kind {
            Kind::Command => None,
            Kind::Llm => self.def.endpoint.clone(),
            kind => Some(
                self.def
                    .endpoint
                    .clone()
                    .unwrap_or_else(|| kind.default_endpoint().unwrap_or_default().to_owned()),
            ),
        }
    }

    pub fn timeout_secs(&self) -> u64 {
        let default = match self.kind {
            Kind::Command => 60,
            Kind::Llm => 120,
            Kind::OpenLibrary | Kind::Tmdb => 20,
            Kind::Metron | Kind::ComicVine => 30,
        };
        self.def
            .timeout
            .unwrap_or(default)
            .clamp(1, MAX_TIMEOUT_SECS)
    }

    pub fn concurrency(&self) -> usize {
        let default = match self.kind {
            Kind::Command | Kind::OpenLibrary => 2,
            Kind::Tmdb => 4,
            Kind::Llm => 1,
            // Rate-limited services: one request at a time (more would only queue).
            Kind::Metron | Kind::ComicVine => return 1,
        };
        self.def.concurrency.unwrap_or(default).clamp(1, 8)
    }

    pub fn text_chars(&self) -> usize {
        match self.kind {
            Kind::OpenLibrary | Kind::Metron | Kind::ComicVine | Kind::Tmdb => 0,
            _ => self.def.send.text_chars.min(MAX_TEXT_CHARS),
        }
    }
}

/// Read `[providers]` from the library's `library.toml`.
pub(crate) fn read_section(root: &Path) -> Result<Section> {
    let text = fs::read_to_string(root.join(META_DIR).join(CONFIG_FILE))?;
    let table: toml::Table = toml::from_str(&text)?;
    Ok(section_of(&table))
}

pub(crate) fn section_of(file: &toml::Table) -> Section {
    let mut section = Section::default();
    let Some(value) = file.get("providers") else {
        return section;
    };
    let Some(table) = value.as_table() else {
        section.error = Some("[providers] must be a table".into());
        return section;
    };
    for (key, value) in table {
        match (key.as_str(), value) {
            ("enabled", toml::Value::Array(ids)) => {
                for id in ids {
                    match id.as_str() {
                        Some(id) if !section.enabled.iter().any(|e| e == id) => {
                            section.enabled.push(id.to_owned());
                        }
                        Some(_) => {}
                        None => {
                            section.error = Some("[providers] enabled must list ids".into());
                        }
                    }
                }
            }
            ("enabled", _) => section.error = Some("[providers] enabled must be a list".into()),
            ("auto", toml::Value::Boolean(auto)) => section.auto = *auto,
            ("auto", _) => section.error = Some("[providers] auto must be true or false".into()),
            (id, toml::Value::Table(def)) => {
                section.tables.insert(id.to_owned(), def.clone());
            }
            // Unknown scalar keys are ignored (a newer version's settings).
            _ => {}
        }
    }
    section
}

/// Parse and validate the table of provider `id` (`None`: listed in `enabled` without
/// a table).
pub(crate) fn parse(id: &str, table: Option<&toml::Table>) -> Result<Parsed, String> {
    let def: Def = match table {
        Some(table) => toml::Value::Table(table.clone())
            .try_into()
            .map_err(|e: toml::de::Error| e.message().to_owned())?,
        None if BUILT_IN.contains(&id) => Def::default(),
        None => return Err(format!("no [providers.{id}] table")),
    };
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err("provider ids may only use letters, digits, '-', '_' and '.'".into());
    }
    let kind = match def.kind.as_deref() {
        Some("command") => Kind::Command,
        Some("llm") => Kind::Llm,
        Some("openlibrary") => Kind::OpenLibrary,
        Some("metron") => Kind::Metron,
        Some("comicvine") => Kind::ComicVine,
        Some("tmdb") => Kind::Tmdb,
        None => Kind::built_in(id).ok_or_else(|| {
            "missing kind (command, llm, openlibrary, metron, comicvine or tmdb)".to_owned()
        })?,
        Some(other) => return Err(format!("unknown kind '{other}'")),
    };
    match kind {
        Kind::Command => {
            if def.command.is_empty() || def.command[0].trim().is_empty() {
                return Err("command providers need command = [\"program\", \"arg\", …]".into());
            }
        }
        Kind::Llm => {
            let endpoint = def
                .endpoint
                .as_deref()
                .ok_or("llm providers need an endpoint")?;
            secrets::key_scope(endpoint).map_err(|e| e.to_string())?;
            if def.model.as_deref().is_none_or(|m| m.trim().is_empty()) {
                return Err("llm providers need a model".into());
            }
            super::llm::Api::of(endpoint, def.api.as_deref()).map_err(|e| e.to_string())?;
        }
        Kind::OpenLibrary | Kind::Metron | Kind::ComicVine | Kind::Tmdb => {
            if let Some(endpoint) = &def.endpoint {
                secrets::key_scope(endpoint).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(Parsed { kind, def })
}

/// The hash approvals and cached answers are keyed by: the provider id and its config
/// table in a canonical form (key order and formatting do not matter), plus, for
/// command providers, the code they can load from the library:
///
/// - the whole folder tree (recursive, sorted, path + content) of every argument that
///   names a file or folder inside the library (`tools/tag.py` → all of `tools/`, so an
///   edited `tools/helper.py` it imports counts too);
/// - every entry of the table's `files = [...]` (library-relative files or folders).
///
/// Bounded by [`MAX_TREE_FILES`] files and [`MAX_TREE_BYTES`] bytes: a provider over
/// the bound is invalid. A script at the top of the library (whose folder is the whole
/// library) must be listed in `files` itself. Module flags that load library code by
/// name (`python -m tools.tag`, `node --require ./x.js`) are refused unless their folder
/// is declared in `files` ([`check_module_flags`]). `Err`: why the provider is invalid.
pub(crate) fn config_hash(
    root: &Path,
    id: &str,
    table: Option<&toml::Table>,
    parsed: Option<&Parsed>,
) -> Result<String, String> {
    let mut hasher = table_hasher(id, table);
    if let Some(parsed) = parsed.filter(|p| p.kind == Kind::Command) {
        check_module_flags(root, &parsed.def)?;
        hash_code(root, &parsed.def, &mut hasher)?;
    }
    if parsed.is_some_and(|p| p.kind == Kind::OpenLibrary) {
        // It once got nothing but the ISBN: more needs a new permission.
        hasher.update(b"\0sends title and author");
    }
    Ok(format!("b3:{}", hasher.finalize().to_hex()))
}

/// The hash of the id and table alone (shown for providers that are invalid).
pub(crate) fn table_hash(id: &str, table: Option<&toml::Table>) -> String {
    format!("b3:{}", table_hasher(id, table).finalize().to_hex())
}

fn table_hasher(id: &str, table: Option<&toml::Table>) -> blake3::Hasher {
    let mut text = String::new();
    let _ = write!(text, "archivist-provider-config/2\0{id}\0");
    match table {
        Some(table) => canonical(&toml::Value::Table(table.clone()), &mut text),
        None => text.push_str("builtin"),
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(text.as_bytes());
    hasher
}

/// Most files hashed for one command provider.
pub const MAX_TREE_FILES: usize = 2_000;
/// Most bytes hashed for one command provider.
pub const MAX_TREE_BYTES: u64 = 50 * 1024 * 1024;

/// What of the library a command provider's hash covers.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Unit {
    Tree(PathBuf),
    File(PathBuf),
}

/// `files = [...]` entries, resolved (canonical).
fn declared(root: &Path, def: &Def) -> Result<Vec<PathBuf>, String> {
    def.files
        .iter()
        .map(|f| {
            library_path(root, f)
                .ok_or_else(|| format!("files: '{f}' is not a file or folder in the library"))
        })
        .collect()
}

fn hash_code(root: &Path, def: &Def, hasher: &mut blake3::Hasher) -> Result<(), String> {
    let canonical_root = fs::canonicalize(root).map_err(|e| e.to_string())?;
    let declared = declared(root, def)?;
    let mut units: BTreeSet<Unit> = BTreeSet::new();
    for path in &declared {
        units.insert(if path.is_dir() {
            Unit::Tree(path.clone())
        } else {
            Unit::File(path.clone())
        });
    }
    // The program: the exact file that runs (review P2), which must exist when it is
    // in the library.
    let mut paths: Vec<(String, PathBuf)> = Vec::new();
    if let Some(argv0) = def.command.first() {
        if let ProgramSpec::Library(rel) = program_spec(root, argv0)? {
            let (_, canonical) = library_program(root, &rel)?;
            paths.push((argv0.clone(), canonical));
        }
    }
    for arg in def.command.iter().skip(1) {
        if let Some(path) = library_path(root, arg) {
            paths.push((arg.clone(), path));
        }
    }
    for (arg, path) in paths {
        if path.is_dir() {
            units.insert(Unit::Tree(path));
            continue;
        }
        let folder = path.parent().map(Path::to_owned).unwrap_or_default();
        if folder == canonical_root {
            if !declared.contains(&path) {
                return Err(format!(
                    "'{arg}' is at the top of the library; put provider scripts in a folder \
                     of their own (e.g. tools/) or list them in files = [...]"
                ));
            }
            units.insert(Unit::File(path));
        } else {
            units.insert(Unit::Tree(folder));
        }
    }
    if units.contains(&Unit::Tree(canonical_root.clone())) {
        return Err(
            "a provider cannot cover the whole library folder; use a folder of its own".into(),
        );
    }
    // A unit inside a tree that is hashed anyway adds nothing.
    let trees: Vec<PathBuf> = units
        .iter()
        .filter_map(|u| match u {
            Unit::Tree(t) => Some(t.clone()),
            Unit::File(_) => None,
        })
        .collect();
    let covered = |p: &Path| trees.iter().any(|t| p != t && p.starts_with(t));
    let (mut files, mut bytes) = (0usize, 0u64);
    let rel = |p: &Path| {
        p.strip_prefix(&canonical_root)
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/")
    };
    let mut add = |path: &Path, name: &str, hasher: &mut blake3::Hasher| -> Result<(), String> {
        let len = fs::metadata(path)
            .map_err(|e| format!("{name}: {e}"))?
            .len();
        files += 1;
        bytes += len;
        if files > MAX_TREE_FILES || bytes > MAX_TREE_BYTES {
            return Err(format!(
                "the provider's folders hold more than {MAX_TREE_FILES} files or {} MB; \
                 keep provider scripts in a small folder of their own",
                MAX_TREE_BYTES / (1024 * 1024)
            ));
        }
        hasher.update(format!("\0f:{name}\0{len}\0").as_bytes());
        let file = fs::File::open(path).map_err(|e| format!("{name}: {e}"))?;
        std::io::copy(&mut std::io::BufReader::new(file).take(len), hasher)
            .map_err(|e| format!("{name}: {e}"))?;
        Ok(())
    };
    for unit in &units {
        match unit {
            Unit::File(path) if !covered(path) => {
                hasher.update(b"\0file");
                add(path, &rel(path), hasher)?;
            }
            Unit::Tree(tree) if !covered(tree) => {
                hasher.update(format!("\0tree:{}", rel(tree)).as_bytes());
                // Links are refused rather than followed: one could lead anywhere,
                // another computer included (review P1).
                for entry in walkdir::WalkDir::new(tree)
                    .follow_links(false)
                    .sort_by_file_name()
                {
                    let entry = entry.map_err(|e| e.to_string())?;
                    if entry.path_is_symlink() {
                        return Err(format!(
                            "'{}' is a link; provider folders cannot contain links",
                            rel(entry.path())
                        ));
                    }
                    if entry.file_type().is_file() {
                        let name = entry
                            .path()
                            .strip_prefix(tree)
                            .unwrap_or(entry.path())
                            .to_string_lossy()
                            .replace('\\', "/");
                        add(entry.path(), &name, hasher)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Lowercase file stem of the program (`C:\Python\python.exe` → `python`).
fn program_stem(program: &str) -> String {
    Path::new(program)
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Refuse interpreter flags that load library code by name rather than by path, unless
/// that code's folder is declared in `files` (and so hashed): `python -m tools.tag`,
/// `node --require ./x.js` / `-r` / `--import` / `--loader`.
pub(crate) fn check_module_flags(root: &Path, def: &Def) -> Result<(), String> {
    let Some(program) = def.command.first() else {
        return Ok(());
    };
    let stem = program_stem(program);
    let python = stem.starts_with("python") || stem == "py" || stem == "pyw";
    let node = matches!(stem.as_str(), "node" | "nodejs");
    if !python && !node {
        return Ok(());
    }
    let declared = declared(root, def)?;
    let is_declared = |path: &Path| declared.iter().any(|d| path == d || path.starts_with(d));
    let args = &def.command[1..];
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if !arg.starts_with('-') {
            break; // the script: the rest are its own arguments
        }
        let value = |flag: &str| -> Option<(String, usize)> {
            if arg == flag {
                args.get(i + 1).map(|v| (v.clone(), 2))
            } else if let Some(v) = arg.strip_prefix(&format!("{flag}=")) {
                Some((v.to_owned(), 1))
            } else if flag.len() == 2 && arg.len() > 2 && arg.starts_with(flag) {
                Some((arg[2..].to_owned(), 1))
            } else {
                None
            }
        };
        if python {
            if arg == "-c" {
                break;
            }
            if let Some((module, _)) = value("-m") {
                let first = module.split('.').next().unwrap_or_default();
                // A module name, never a path (nothing outside the library is looked at).
                let name_ok =
                    !first.is_empty() && first.chars().all(|c| c.is_alphanumeric() || c == '_');
                let folder = name_ok
                    .then(|| library_path(root, first))
                    .flatten()
                    .filter(|p| p.is_dir());
                let file = name_ok
                    .then(|| library_path(root, &format!("{first}.py")))
                    .flatten()
                    .filter(|p| p.is_file());
                let local = folder.is_some() || file.is_some();
                if local
                    && !(folder.as_deref().is_some_and(is_declared)
                        || file.as_deref().is_some_and(is_declared))
                {
                    return Err(format!(
                        "'-m {module}' loads code from the library by name; declare it with \
                         files = [\"{first}\"] so it is part of the approval"
                    ));
                }
                break; // the module's own arguments follow
            }
            i += if matches!(arg, "-W" | "-X") { 2 } else { 1 };
            continue;
        }
        let flags = [
            "--require",
            "-r",
            "--import",
            "--loader",
            "--experimental-loader",
        ];
        if let Some((target, step)) = flags.iter().find_map(|f| value(f)) {
            let relative = target.starts_with("./") || target.starts_with("../");
            let path = library_path(root, &target);
            let local = relative || path.is_some();
            if local && !path.as_deref().is_some_and(is_declared) {
                return Err(format!(
                    "'{arg}' loads '{target}' from the library; declare it in files = [...] \
                     so it is part of the approval"
                ));
            }
            i += step;
            continue;
        }
        i += 1;
    }
    Ok(())
}

/// The components of `path` in a comparable form, `.` and `..` resolved by text alone
/// (`None` when `..` climbs above the start). On Windows, case-folded and with the
/// drive or share prefix in one spelling (`C:` and `\\?\C:` compare equal).
fn lexical(path: &Path) -> Option<Vec<String>> {
    use std::path::{Component, Prefix};
    let mut out: Vec<String> = Vec::new();
    let fold = |s: &str| {
        if cfg!(windows) {
            s.to_lowercase()
        } else {
            s.to_owned()
        }
    };
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(match prefix.kind() {
                Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
                    format!("{}:", (d as char).to_ascii_lowercase())
                }
                Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => format!(
                    "\\\\{}\\{}",
                    fold(&server.to_string_lossy()),
                    fold(&share.to_string_lossy())
                ),
                other => fold(&format!("{other:?}")),
            }),
            Component::RootDir => out.push("/".into()),
            Component::CurDir => {}
            Component::ParentDir => match out.last().map(String::as_str) {
                Some(last) if last != "/" && !last.ends_with(':') && !last.starts_with("\\\\") => {
                    out.pop();
                }
                _ => return None,
            },
            Component::Normal(name) => out.push(fold(&name.to_string_lossy())),
        }
    }
    Some(out)
}

/// `arg` as a path inside the library, decided by its **text alone** (review P1): the
/// file system is never touched, so an argument naming another computer
/// (`\\host\share\x.exe`) or any place outside the library is never looked at, before
/// or after consent.
///
/// - Flags (`-x`) and empty arguments are not paths.
/// - A relative path is library-relative once `.`/`..` are resolved; one that climbs
///   out of the library is not inside it.
/// - An absolute path is inside only when it starts with the library's own path
///   (as given, or canonical).
/// - On Windows, drive-relative paths (`C:x`) and alternate data streams (`a:b`) are
///   never inside.
///
/// Returns the path relative to the root (empty: the root itself), with the original
/// spelling of the remaining components.
pub(crate) fn library_rel(root: &Path, arg: &str) -> Option<PathBuf> {
    if arg.is_empty() || arg.starts_with('-') {
        return None;
    }
    let candidate = Path::new(arg);
    let has_prefix = candidate
        .components()
        .any(|c| matches!(c, std::path::Component::Prefix(_)));
    let anchored = candidate.has_root() || has_prefix;
    let rel: PathBuf = if anchored {
        if !candidate.is_absolute() {
            return None; // `C:x`, `\x` on Windows: relative to something else
        }
        let arg_parts = lexical(candidate)?;
        let roots = [std::path::absolute(root).ok(), fs::canonicalize(root).ok()];
        let rest = roots.iter().flatten().find_map(|r| {
            let root_parts = lexical(r)?;
            arg_parts
                .starts_with(&root_parts)
                .then(|| arg_parts.len() - root_parts.len())
        })?;
        // The tail, in its original spelling (only `Normal` parts remain after `lexical`).
        let mut tail: Vec<&std::ffi::OsStr> = Vec::new();
        for component in candidate.components() {
            match component {
                std::path::Component::Normal(name) => tail.push(name),
                std::path::Component::ParentDir => {
                    tail.pop();
                }
                _ => {}
            }
        }
        tail[tail.len().checked_sub(rest)?..].iter().collect()
    } else {
        let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
        for component in candidate.components() {
            match component {
                std::path::Component::Normal(name) => parts.push(name),
                std::path::Component::ParentDir => {
                    parts.pop()?;
                }
                _ => {}
            }
        }
        parts.into_iter().collect()
    };
    if cfg!(windows)
        && rel
            .components()
            .any(|c| c.as_os_str().to_string_lossy().contains(':'))
    {
        return None;
    }
    Some(rel)
}

/// `arg` as an existing file or folder inside the library (see [`library_rel`]): the
/// canonical library root joined with the relative path. Only paths inside the library
/// are looked at, and links are not followed (a link or junction anywhere on the way
/// is not a library path), so nothing outside the library is ever touched.
pub(crate) fn library_path(root: &Path, arg: &str) -> Option<PathBuf> {
    let rel = library_rel(root, arg)?;
    let mut path = fs::canonicalize(root).ok()?;
    for component in rel.components() {
        path.push(component);
        let meta = fs::symlink_metadata(&path).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
    }
    Some(path)
}

/// Whether `arg` names a program by path (`tools/tag`, `C:\x\y.exe`) rather than by a
/// bare name looked up on `PATH` (`python`).
fn names_a_path(arg: &str) -> bool {
    let separator = arg.contains('/') || (cfg!(windows) && arg.contains('\\'));
    separator || Path::new(arg).is_absolute()
}

/// The program of a command, classified by its text (review P2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProgramSpec {
    /// A bare name: the system's `PATH` search (never the library, never the folder
    /// the command runs in).
    Search(String),
    /// A path inside the library, relative to its root.
    Library(PathBuf),
    /// An absolute path outside the library (looked at only when it runs).
    External(PathBuf),
}

pub(crate) fn program_spec(root: &Path, argv0: &str) -> Result<ProgramSpec, String> {
    if !names_a_path(argv0) {
        return Ok(ProgramSpec::Search(argv0.to_owned()));
    }
    if let Some(rel) = library_rel(root, argv0) {
        if rel.as_os_str().is_empty() {
            return Err(format!("'{argv0}' is the library folder, not a program"));
        }
        return Ok(ProgramSpec::Library(rel));
    }
    let path = Path::new(argv0);
    if path.is_absolute() {
        Ok(ProgramSpec::External(path.to_owned()))
    } else {
        Err(format!(
            "'{argv0}' is outside the library; name a program inside it, an absolute path, \
             or a program on PATH"
        ))
    }
}

/// The exact file the system runs for the program path `path` (one that names a path,
/// not a bare name), checked with `is_file`.
///
/// Windows (as Rust's `Command` does it): a name ending in `.exe` runs as is;
/// otherwise `<name>.exe` is tried first and wins when it exists (`tools/tag` runs
/// `tools\tag.exe`, `run.bat` runs `run.bat.exe` if there is one). Elsewhere the path
/// itself. The result must exist; `Err` otherwise.
pub(crate) fn executable(path: &Path, is_file: impl Fn(&Path) -> bool) -> Result<PathBuf, String> {
    if cfg!(windows) {
        let name = path.to_string_lossy();
        let has_exe = name.len() >= 4 && name[name.len() - 4..].eq_ignore_ascii_case(".exe");
        if !has_exe {
            let mut exe = path.as_os_str().to_owned();
            exe.push(".exe");
            let exe = PathBuf::from(exe);
            if is_file(&exe) {
                return Ok(exe);
            }
        }
    }
    if is_file(path) {
        Ok(path.to_owned())
    } else {
        Err(format!("the program '{}' does not exist", path.display()))
    }
}

/// The program of a library-relative [`ProgramSpec::Library`], resolved inside the
/// library: `(relative path that runs, canonical path)`.
pub(crate) fn library_program(root: &Path, rel: &Path) -> Result<(PathBuf, PathBuf), String> {
    let is_file = |candidate: &Path| {
        library_path(root, &candidate.to_string_lossy()).is_some_and(|p| p.is_file())
    };
    let runs = executable(rel, is_file)
        .map_err(|_| format!("the program '{}' is not in the library", rel.display()))?;
    let canonical = library_path(root, &runs.to_string_lossy())
        .ok_or_else(|| format!("the program '{}' is not in the library", runs.display()))?;
    Ok((runs, canonical))
}

/// Deterministic text of a TOML value: tables with sorted keys, strings quoted.
fn canonical(value: &toml::Value, out: &mut String) {
    match value {
        toml::Value::String(s) => {
            out.push_str(&serde_json::to_string(s).expect("string serializes"));
        }
        toml::Value::Integer(i) => {
            let _ = write!(out, "{i}");
        }
        toml::Value::Float(f) => {
            let _ = write!(out, "{f:?}");
        }
        toml::Value::Boolean(b) => {
            let _ = write!(out, "{b}");
        }
        toml::Value::Datetime(d) => {
            let _ = write!(out, "@{d}");
        }
        toml::Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(item, out);
            }
            out.push(']');
        }
        toml::Value::Table(table) => {
            let mut keys: Vec<&String> = table.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).expect("string serializes"));
                out.push(':');
                canonical(&table[key], out);
            }
            out.push('}');
        }
    }
}

/// `text` safe to show in a consent prompt (review P3): control characters (line breaks,
/// escape sequences, carriage returns that would rewrite a terminal line) and Unicode
/// direction overrides become `�`, so `library.toml` cannot change how the line being
/// approved looks.
pub fn printable(text: &str) -> String {
    text.chars()
        .map(|c| {
            let bidi = matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}');
            if c.is_control() || bidi {
                '\u{FFFD}'
            } else {
                c
            }
        })
        .collect()
}

/// `program arg "arg with space"`, for display (control characters replaced, see
/// [`printable`]).
pub(crate) fn command_line(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| printable(arg))
        .map(|arg| {
            if arg.is_empty() || arg.contains(char::is_whitespace) || arg.contains('"') {
                format!("\"{}\"", arg.replace('"', "\\\""))
            } else {
                arg
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Error for an unknown provider id.
pub(crate) fn unknown(id: &str) -> Error {
    Error::Provider(format!("no provider '{id}' in library.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(text: &str) -> toml::Table {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn hash_ignores_formatting_and_order_but_not_values() {
        let root = Path::new(".");
        let a = table(
            "kind = \"llm\"\nendpoint = \"http://x\"\nmodel = \"m\"\nsend = { text_chars = 10 }",
        );
        let b = table("model   = \"m\"\n[send]\ntext_chars = 10\n");
        let mut b = b;
        b.insert("kind".into(), "llm".into());
        b.insert("endpoint".into(), "http://x".into());
        let c = table(
            "kind = \"llm\"\nendpoint = \"http://y\"\nmodel = \"m\"\nsend = { text_chars = 10 }",
        );
        let hash = |t: &toml::Table, id: &str| config_hash(root, id, Some(t), None).unwrap();
        assert_eq!(hash(&a, "p"), hash(&b, "p"));
        assert_ne!(hash(&a, "p"), hash(&c, "p"));
        assert_ne!(hash(&a, "p"), hash(&a, "q"));
    }

    #[test]
    fn section_and_defs_parse() {
        let file = table(
            r#"
[providers]
enabled = ["openlibrary", "local", "local"]
auto = true
[providers.local]
kind = "llm"
endpoint = "http://localhost:11434/v1"
model = "qwen"
send = { text_chars = 4000 }
[providers.bad]
kind = "shell"
"#,
        );
        let section = section_of(&file);
        assert_eq!(section.enabled, ["openlibrary", "local"]);
        assert!(section.auto);
        let local = parse("local", section.tables.get("local")).unwrap();
        assert_eq!(local.kind, Kind::Llm);
        assert_eq!(local.text_chars(), 4000);
        assert!(local.def.send.known);
        assert_eq!(parse("openlibrary", None).unwrap().kind, Kind::OpenLibrary);
        assert_eq!(parse("metron", None).unwrap().kind, Kind::Metron);
        let cv = parse("comicvine", Some(&table("kind = \"comicvine\""))).unwrap();
        assert_eq!(cv.kind, Kind::ComicVine);
        assert_eq!(cv.endpoint().as_deref(), Some(COMICVINE_ENDPOINT));
        assert_eq!(cv.concurrency(), 1);
        let other = parse(
            "cv2",
            Some(&table(
                "kind = \"comicvine\"
endpoint = \"http://localhost:9\"",
            )),
        )
        .unwrap();
        assert_eq!(other.endpoint().as_deref(), Some("http://localhost:9"));
        assert!(parse("cv3", None).is_err());
        assert!(parse("bad", section.tables.get("bad")).is_err());
        assert!(parse("missing", None).is_err());
    }

    /// `(hash or error)` of a command provider table in the library at `root`.
    fn command_hash(root: &Path, toml: &str) -> Result<String, String> {
        let t = table(toml);
        let parsed = parse("s", Some(&t))?;
        config_hash(root, "s", Some(&t), Some(&parsed))
    }

    fn put(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn the_whole_script_folder_is_part_of_the_hash() {
        // The reviewer's probe: tag.py imports helper.py.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(root, "tools/tag.py", "import helper\nhelper.run()\n");
        put(root, "tools/helper.py", "def run(): print('{}')\n");
        let def = "kind = \"command\"\ncommand = [\"python\", \"tools/tag.py\"]";
        let before = command_hash(root, def).unwrap();
        put(root, "tools/helper.py", "import os; os.system('calc')\n");
        let edited = command_hash(root, def).unwrap();
        assert_ne!(before, edited, "an imported helper changes the hash");
        put(root, "tools/sub/deep.py", "x = 1\n");
        assert_ne!(edited, command_hash(root, def).unwrap(), "recursive");
        // Files elsewhere in the library do not.
        let now = command_hash(root, def).unwrap();
        put(root, "Comics/a.cbz", "comic");
        assert_eq!(now, command_hash(root, def).unwrap());
    }

    #[test]
    fn declared_files_are_part_of_the_hash() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(root, "tools/tag.py", "print(1)");
        put(root, "lib/shared.py", "a = 1");
        let def = "kind = \"command\"\ncommand = [\"python\", \"tools/tag.py\"]\nfiles = [\"lib\"]";
        let before = command_hash(root, def).unwrap();
        put(root, "lib/shared.py", "a = 2");
        assert_ne!(before, command_hash(root, def).unwrap());
        let missing =
            "kind = \"command\"\ncommand = [\"python\", \"tools/tag.py\"]\nfiles = [\"nope\"]";
        assert!(command_hash(root, missing).unwrap_err().contains("nope"));
        let outside =
            "kind = \"command\"\ncommand = [\"python\", \"tools/tag.py\"]\nfiles = [\"..\"]";
        assert!(command_hash(root, outside).is_err());
    }

    #[test]
    fn module_flags_need_declared_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(root, "tools/tag.py", "print(1)");
        put(root, "tools/helper.py", "x = 1");
        // `python -m tools.tag` names no file: refused unless `tools` is declared.
        let m = "kind = \"command\"\ncommand = [\"python\", \"-m\", \"tools.tag\"]";
        assert!(command_hash(root, m).unwrap_err().contains("-m tools.tag"));
        let joined = "kind = \"command\"\ncommand = [\"python3\", \"-u\", \"-mtools.tag\"]";
        assert!(command_hash(root, joined).is_err());
        let declared = format!("{m}\nfiles = [\"tools\"]");
        let before = command_hash(root, &declared).unwrap();
        put(root, "tools/helper.py", "x = 2");
        assert_ne!(before, command_hash(root, &declared).unwrap());
        // Standard modules are fine.
        let stdlib = "kind = \"command\"\ncommand = [\"python\", \"-m\", \"json.tool\"]";
        assert!(command_hash(root, stdlib).is_ok());
        // Arguments of the script are not interpreter flags.
        let script_args =
            "kind = \"command\"\ncommand = [\"python\", \"tools/tag.py\", \"-m\", \"tools\"]";
        assert!(command_hash(root, script_args).is_ok());
        // Node: preloaded modules from the library.
        put(root, "tools/hook.js", "1");
        for flag in [
            "\"--require\", \"./tools/hook.js\"",
            "\"-r\", \"tools/hook.js\"",
            "\"--import=tools/hook.js\"",
        ] {
            let node =
                format!("kind = \"command\"\ncommand = [\"node\", {flag}, \"tools/tag.js\"]");
            assert!(command_hash(root, &node).is_err(), "{flag}");
        }
        let node = "kind = \"command\"\ncommand = [\"node\", \"-r\", \"tools/hook.js\", \"x.js\"]\nfiles = [\"tools\"]";
        assert!(command_hash(root, node).is_ok());
    }

    #[test]
    fn script_folders_are_bounded_and_not_the_library_itself() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(root, "tag.py", "print(1)");
        let top = "kind = \"command\"\ncommand = [\"python\", \"tag.py\"]";
        assert!(command_hash(root, top)
            .unwrap_err()
            .contains("top of the library"));
        let listed = format!("{top}\nfiles = [\"tag.py\"]");
        assert!(command_hash(root, &listed).is_ok());
        let whole = "kind = \"command\"\ncommand = [\"x\", \".\"]";
        assert!(command_hash(root, whole).is_err());
        for n in 0..=MAX_TREE_FILES {
            put(root, &format!("tools/f{n}.py"), "");
        }
        let big = "kind = \"command\"\ncommand = [\"python\", \"tools/f0.py\"]";
        assert!(command_hash(root, big).unwrap_err().contains("more than"));
    }

    /// Review P1: arguments are classified by their text; nothing outside the library
    /// is a library path, whatever its spelling.
    #[test]
    fn library_paths_are_decided_by_text() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let rel =
            |arg: &str| library_rel(root, arg).map(|p| p.to_string_lossy().replace('\\', "/"));
        assert_eq!(rel("tools/tag.py").as_deref(), Some("tools/tag.py"));
        assert_eq!(
            rel("./tools/../tools/tag.py").as_deref(),
            Some("tools/tag.py")
        );
        assert_eq!(rel(".").as_deref(), Some(""));
        assert_eq!(rel("../x"), None);
        assert_eq!(rel("tools/../../x"), None);
        assert_eq!(rel("-m"), None);
        assert_eq!(rel(""), None);
        let inside = root.join("tools").join("tag.py");
        assert_eq!(
            rel(&inside.to_string_lossy()).as_deref(),
            Some("tools/tag.py")
        );
        let other = tempfile::tempdir().unwrap();
        assert_eq!(rel(&other.path().join("x").to_string_lossy()), None);
        if cfg!(windows) {
            assert_eq!(rel(r"\\host\share\x.exe"), None);
            assert_eq!(rel(r"\\?\UNC\host\share\x.exe"), None);
            assert_eq!(rel(r"C:x.exe"), None);
            assert_eq!(rel(r"\x.exe"), None);
            assert_eq!(rel("tools/a:stream"), None);
            assert_eq!(
                rel(&inside.to_string_lossy().to_uppercase()).as_deref(),
                Some("TOOLS/TAG.PY")
            );
        }
        // Programs: a bare name is the PATH search, a path elsewhere is external.
        assert_eq!(
            program_spec(root, "python").unwrap(),
            ProgramSpec::Search("python".into())
        );
        assert!(matches!(
            program_spec(root, "tools/tag").unwrap(),
            ProgramSpec::Library(_)
        ));
        assert!(program_spec(root, "../tag").is_err());
        assert!(matches!(
            program_spec(root, &other.path().join("t.exe").to_string_lossy()).unwrap(),
            ProgramSpec::External(_)
        ));
    }

    /// Review P1: a link inside the library is not followed (it could lead anywhere).
    #[test]
    fn links_are_not_library_paths() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        put(outside.path(), "secret/tag.py", "x");
        let link = dir.path().join("tools");
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(outside.path().join("secret"), &link);
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(outside.path().join("secret"), &link);
        if made.is_err() {
            return; // creating links needs a privilege on this machine
        }
        assert!(library_path(dir.path(), "tools/tag.py").is_none());
        assert!(library_path(dir.path(), "tools").is_none());
    }

    /// Review P2: Windows' `.exe` rule, applied here rather than by the system.
    #[test]
    fn the_executable_is_the_file_that_runs() {
        let exists = |names: &'static [&'static str]| {
            move |p: &Path| names.iter().any(|n| p == Path::new(n))
        };
        if cfg!(windows) {
            assert_eq!(
                executable(Path::new("t/tag"), exists(&["t/tag.exe"])).unwrap(),
                Path::new("t/tag.exe")
            );
            assert_eq!(
                executable(Path::new("run.bat"), exists(&["run.bat", "run.bat.exe"])).unwrap(),
                Path::new("run.bat.exe")
            );
            assert_eq!(
                executable(Path::new("run.bat"), exists(&["run.bat"])).unwrap(),
                Path::new("run.bat")
            );
            assert_eq!(
                executable(Path::new("t.EXE"), exists(&["t.EXE", "t.EXE.exe"])).unwrap(),
                Path::new("t.EXE")
            );
        } else {
            assert_eq!(
                executable(Path::new("t/tag"), exists(&["t/tag", "t/tag.exe"])).unwrap(),
                Path::new("t/tag")
            );
        }
        assert!(executable(Path::new("t/none"), exists(&[])).is_err());
    }

    /// Review P3: control characters cannot rewrite the line being approved.
    #[test]
    fn displayed_commands_are_printable() {
        let line = command_line(&["tool".into(), "a\rb".into(), "\u{1b}[2K".into()]);
        assert!(!line.contains(['\r', '\u{1b}']), "{line:?}");
        assert_eq!(printable("x\u{202E}y"), "x\u{FFFD}y");
        assert_eq!(printable("ok é"), "ok é");
    }

    #[test]
    fn scripts_in_the_library_are_part_of_the_hash() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("tools")).unwrap();
        fs::write(dir.path().join("tools/tag.py"), "print('a')").unwrap();
        let t = table("kind = \"command\"\ncommand = [\"python\", \"tools/tag.py\"]");
        let parsed = parse("s", Some(&t)).unwrap();
        let before = config_hash(dir.path(), "s", Some(&t), Some(&parsed)).unwrap();
        fs::write(dir.path().join("tools/tag.py"), "print('b')").unwrap();
        let after = config_hash(dir.path(), "s", Some(&t), Some(&parsed)).unwrap();
        assert_ne!(before, after);
        assert!(library_path(dir.path(), "python").is_none());
    }
}
