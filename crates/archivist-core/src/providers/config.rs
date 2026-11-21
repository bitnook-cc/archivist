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
use std::{collections::BTreeMap, fmt::Write as _, fs, path::Path};

/// Default endpoint of the built-in Open Library provider.
pub const OPENLIBRARY_ENDPOINT: &str = "https://openlibrary.org";
/// Ids that name a built-in provider, usable in `enabled` without a table.
pub(crate) const BUILT_IN: &[&str] = &["openlibrary"];
/// Largest script file hashed into a command provider's config hash.
const MAX_HASHED_FILE: u64 = 16 * 1024 * 1024;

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
}

/// Provider kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Command,
    Llm,
    OpenLibrary,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Command => "command",
            Kind::Llm => "llm",
            Kind::OpenLibrary => "openlibrary",
        }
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
            Kind::OpenLibrary => Some(
                self.def
                    .endpoint
                    .clone()
                    .unwrap_or_else(|| OPENLIBRARY_ENDPOINT.to_owned()),
            ),
        }
    }

    pub fn timeout_secs(&self) -> u64 {
        let default = match self.kind {
            Kind::Command => 60,
            Kind::Llm => 120,
            Kind::OpenLibrary => 20,
        };
        self.def.timeout.unwrap_or(default).clamp(1, 3600)
    }

    pub fn concurrency(&self) -> usize {
        let default = match self.kind {
            Kind::Command | Kind::OpenLibrary => 2,
            Kind::Llm => 1,
        };
        self.def.concurrency.unwrap_or(default).clamp(1, 8)
    }

    pub fn text_chars(&self) -> usize {
        match self.kind {
            Kind::OpenLibrary => 0,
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
        None if id == "openlibrary" => Kind::OpenLibrary,
        None => return Err("missing kind (command, llm or openlibrary)".into()),
        // TODO(M7+): Metron and ComicVine (comics) need accounts; add them as built-ins.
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
            secrets::origin(endpoint).map_err(|e| e.to_string())?;
            if def.model.as_deref().is_none_or(|m| m.trim().is_empty()) {
                return Err("llm providers need a model".into());
            }
        }
        Kind::OpenLibrary => {
            if let Some(endpoint) = &def.endpoint {
                secrets::origin(endpoint).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(Parsed { kind, def })
}

/// The hash approvals and cached answers are keyed by: the provider id and its config
/// table in a canonical form (key order and formatting do not matter), plus, for
/// command providers, the contents of every argument that names a file inside the
/// library (`tools/tag.py`), so a script changed by a sync needs a new approval too.
pub(crate) fn config_hash(
    root: &Path,
    id: &str,
    table: Option<&toml::Table>,
    parsed: Option<&Parsed>,
) -> String {
    let mut text = String::new();
    let _ = write!(text, "archivist-provider-config/1\0{id}\0");
    match table {
        Some(table) => canonical(&toml::Value::Table(table.clone()), &mut text),
        None => text.push_str("builtin"),
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(text.as_bytes());
    if let Some(parsed) = parsed.filter(|p| p.kind == Kind::Command) {
        for (index, arg) in parsed.def.command.iter().enumerate() {
            if let Some(path) = library_file(root, arg) {
                hasher.update(format!("\0file:{index}:").as_bytes());
                match fs::File::open(&path) {
                    Ok(file) if file.metadata().is_ok_and(|m| m.len() <= MAX_HASHED_FILE) => {
                        let mut file = std::io::BufReader::new(file);
                        let _ = std::io::copy(&mut file, &mut hasher);
                    }
                    _ => {
                        hasher.update(b"unreadable");
                    }
                }
            }
        }
    }
    format!("b3:{}", hasher.finalize().to_hex())
}

/// `arg` as a file inside the library, if it names one (relative to the root, or
/// absolute under it).
pub(crate) fn library_file(root: &Path, arg: &str) -> Option<std::path::PathBuf> {
    if arg.is_empty() || arg.starts_with('-') {
        return None;
    }
    let candidate = Path::new(arg);
    let path = if candidate.is_absolute() {
        candidate.to_owned()
    } else {
        root.join(candidate)
    };
    if !path.is_file() {
        return None;
    }
    let root = fs::canonicalize(root).ok()?;
    let path = fs::canonicalize(&path).ok()?;
    path.starts_with(&root).then_some(path)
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

/// `program arg "arg with space"`, for display.
pub(crate) fn command_line(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| {
            if arg.is_empty() || arg.contains(char::is_whitespace) || arg.contains('"') {
                format!("\"{}\"", arg.replace('"', "\\\""))
            } else {
                arg.clone()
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
        let hash = |t: &toml::Table, id: &str| config_hash(root, id, Some(t), None);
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
        assert!(parse("bad", section.tables.get("bad")).is_err());
        assert!(parse("missing", None).is_err());
    }

    #[test]
    fn scripts_in_the_library_are_part_of_the_hash() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("tools")).unwrap();
        fs::write(dir.path().join("tools/tag.py"), "print('a')").unwrap();
        let t = table("kind = \"command\"\ncommand = [\"python\", \"tools/tag.py\"]");
        let parsed = parse("s", Some(&t)).unwrap();
        let before = config_hash(dir.path(), "s", Some(&t), Some(&parsed));
        fs::write(dir.path().join("tools/tag.py"), "print('b')").unwrap();
        let after = config_hash(dir.path(), "s", Some(&t), Some(&parsed));
        assert_ne!(before, after);
        assert!(library_file(dir.path(), "python").is_none());
    }
}
