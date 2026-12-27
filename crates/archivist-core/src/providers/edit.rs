//! Writing the `[providers]` section of `library.toml`: adding and removing provider
//! tables, the `enabled` list and the `auto` switch.
//!
//! Edits go through `toml_edit`, so comments, formatting and keys Archivist does not
//! know are kept, and the file is written atomically. They need only the library root,
//! not an open [`crate::Library`]. Writing a definition never approves it: a provider
//! added here still needs this machine's approval ([`super::approve_at`]).

use super::{config, secrets, MAX_TEXT_CHARS};
use crate::{
    library::{config_write_lock, write_atomic, CONFIG_FILE, META_DIR},
    Error, Result,
};
use std::{fs, path::Path};
use toml_edit::{value, Array, DocumentMut, InlineTable, Item, Table};

/// A provider definition to add (the common cases; command providers are written by
/// hand).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderDraft {
    /// The built-in Open Library provider (id `openlibrary`).
    OpenLibrary,
    /// The built-in Metron look-up (id `metron`; needs a login, [`super::set_login`]).
    Metron,
    /// The built-in ComicVine look-up (id `comicvine`; needs an API key,
    /// [`super::set_key`]).
    ComicVine,
    /// The built-in TMDB look-up (id `tmdb`; needs an API key, [`super::set_key`]).
    Tmdb,
    /// An OpenAI-compatible model (id `ai-model`, `ai-model-2`, …).
    Llm {
        /// Usually ends in `/v1`.
        endpoint: String,
        model: String,
        /// Characters of text to send (0 = none; at most [`MAX_TEXT_CHARS`]).
        text_chars: usize,
    },
}

/// Add a provider to `[providers]` and to `enabled` (not approved). Returns its id.
/// Adding a built-in (Open Library, Metron, ComicVine, TMDB) again returns the existing one.
pub fn add(root: &Path, draft: &ProviderDraft) -> Result<String> {
    if let ProviderDraft::Llm {
        endpoint, model, ..
    } = draft
    {
        secrets::origin(endpoint.trim())?;
        if model.trim().is_empty() {
            return Err(Error::Provider("the model name is empty".into()));
        }
    }
    edit(root, |section| match draft {
        ProviderDraft::OpenLibrary
        | ProviderDraft::Metron
        | ProviderDraft::ComicVine
        | ProviderDraft::Tmdb => {
            let id = match draft {
                ProviderDraft::Metron => "metron",
                ProviderDraft::ComicVine => "comicvine",
                ProviderDraft::Tmdb => "tmdb",
                _ => "openlibrary",
            };
            if !section.contains_key(id) {
                let mut table = Table::new();
                table["kind"] = value(id);
                section.insert(id, Item::Table(table));
            }
            enable(section, id)?;
            Ok(id.to_owned())
        }
        ProviderDraft::Llm {
            endpoint,
            model,
            text_chars,
        } => {
            let id = unique_id(section, "ai-model");
            let mut table = Table::new();
            table["kind"] = value("llm");
            table["endpoint"] = value(endpoint.trim());
            table["model"] = value(model.trim());
            let chars = (*text_chars).min(MAX_TEXT_CHARS);
            if chars > 0 {
                let mut send = InlineTable::new();
                send.insert("text_chars", i64::try_from(chars).unwrap_or(0).into());
                table["send"] = value(send);
            }
            section.insert(&id, Item::Table(table));
            enable(section, &id)?;
            Ok(id)
        }
    })
}

/// Remove provider `id`: its table and its place in `enabled`. Returns whether it was
/// there. This machine's approval is not touched ([`super::revoke_at`]).
pub fn remove(root: &Path, id: &str) -> Result<bool> {
    edit(root, |section| {
        let had = section.remove(id).is_some();
        let listed = match section.get_mut("enabled") {
            Some(item) => {
                let enabled = item.as_array_mut().ok_or_else(malformed)?;
                let before = enabled.len();
                enabled.retain(|v| v.as_str() != Some(id));
                enabled.len() != before
            }
            None => false,
        };
        Ok(had || listed)
    })
}

/// Add `id` to the end of `enabled`, or take it out.
pub fn set_enabled(root: &Path, id: &str, enabled: bool) -> Result<()> {
    edit(root, |section| {
        if enabled {
            enable(section, id)
        } else {
            if let Some(item) = section.get_mut("enabled") {
                item.as_array_mut()
                    .ok_or_else(malformed)?
                    .retain(|v| v.as_str() != Some(id));
            }
            Ok(())
        }
    })
}

/// `[providers] auto`: run approved providers after each scan (the app decides).
pub fn set_auto(root: &Path, auto: bool) -> Result<()> {
    edit(root, |section| {
        section.insert("auto", value(auto));
        Ok(())
    })
}

fn malformed() -> Error {
    Error::Provider("[providers] in library.toml is malformed; fix it by hand".into())
}

fn enable(section: &mut Table, id: &str) -> Result<()> {
    if !section.contains_key("enabled") {
        section.insert("enabled", value(Array::new()));
    }
    let enabled = section
        .get_mut("enabled")
        .and_then(Item::as_array_mut)
        .ok_or_else(malformed)?;
    if !enabled.iter().any(|v| v.as_str() == Some(id)) {
        enabled.push(id);
    }
    Ok(())
}

/// `base`, or `base-2`, `base-3`, … when taken (as a table or in `enabled`).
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

/// Change `[providers]` through `f` and write the file atomically, keeping everything
/// else as it was. Nothing is written when `f` fails or the result would not read back.
fn edit<T>(root: &Path, f: impl FnOnce(&mut Table) -> Result<T>) -> Result<T> {
    let path = root.join(META_DIR).join(CONFIG_FILE);
    let _guard = config_write_lock();
    let text = fs::read_to_string(&path)?;
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e| Error::Provider(format!("library.toml cannot be read: {e}")))?;
    if !doc.contains_key("providers") {
        doc.insert("providers", Item::Table(Table::new()));
    }
    let section = doc
        .get_mut("providers")
        .and_then(Item::as_table_mut)
        .ok_or_else(malformed)?;
    let out = f(section)?;
    let text = doc.to_string();
    // Never write what can't be read back.
    let table: toml::Table = toml::from_str(&text)?;
    if let Some(error) = config::section_of(&table).error {
        return Err(Error::Provider(error));
    }
    write_atomic(&path, text.as_bytes())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        providers::{configured_at, Approvals, MemorySecrets, ProviderEnv},
        Library,
    };
    use std::sync::Arc;

    #[test]
    fn edits_keep_comments_and_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::create(dir.path(), "Books", "books").unwrap();
        let path = dir.path().join(META_DIR).join(CONFIG_FILE);
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str(
            "\n# my look-ups\n[providers]\nfuture = \"keep\"\n\n[providers.mine]\nkind = \"command\" # hand-written\ncommand = [\"python\", \"tag.py\"]\n",
        );
        fs::write(&path, text).unwrap();

        let llm = |endpoint: &str, model: &str, text_chars| ProviderDraft::Llm {
            endpoint: endpoint.into(),
            model: model.into(),
            text_chars,
        };
        let root = dir.path();
        assert_eq!(
            add(
                root,
                &llm(" http://localhost:11434/v1 ", "qwen2.5:14b", 4000)
            )
            .unwrap(),
            "ai-model"
        );
        assert_eq!(
            add(root, &ProviderDraft::OpenLibrary).unwrap(),
            "openlibrary"
        );
        assert_eq!(
            add(root, &ProviderDraft::OpenLibrary).unwrap(),
            "openlibrary"
        );
        assert_eq!(
            add(root, &llm("https://api.example.com/v1", "big", 0)).unwrap(),
            "ai-model-2"
        );
        assert_eq!(add(root, &ProviderDraft::Metron).unwrap(), "metron");
        assert_eq!(add(root, &ProviderDraft::ComicVine).unwrap(), "comicvine");
        assert_eq!(add(root, &ProviderDraft::Metron).unwrap(), "metron");
        set_enabled(root, "metron", false).unwrap();
        set_enabled(root, "comicvine", false).unwrap();
        set_auto(root, true).unwrap();
        set_enabled(root, "mine", true).unwrap();
        set_enabled(root, "openlibrary", false).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# my look-ups"), "{text}");
        assert!(text.contains("# hand-written"), "{text}");
        assert!(text.contains("future = \"keep\""), "{text}");
        let section = config::read_section(root).unwrap();
        assert!(section.auto);
        assert_eq!(section.enabled, ["ai-model", "ai-model-2", "mine"]);
        assert_eq!(
            section.tables["ai-model"]["send"]["text_chars"].as_integer(),
            Some(4000)
        );

        let env = ProviderEnv::new(
            Approvals::at(dir.path().join("approvals.json")),
            Arc::new(MemorySecrets::new()),
        );
        let infos = configured_at(root, &lib.config().id, &env).unwrap();
        assert!(infos.iter().all(|i| i.error.is_none()), "{infos:?}");
        assert_eq!(infos.len(), 6);
        let metron = infos.iter().find(|i| i.id == "metron").unwrap();
        assert_eq!(metron.kind, "metron");
        assert_eq!(metron.credential, crate::providers::Credential::Login);
        assert!(metron.credential_required && !metron.has_key);
        let ai = infos.iter().find(|i| i.id == "ai-model").unwrap();
        assert!(ai
            .sends
            .iter()
            .any(|s| s == "up to 4,000 characters of the file's text"));

        assert!(remove(root, "ai-model-2").unwrap());
        assert!(!remove(root, "ai-model-2").unwrap());
        let section = config::read_section(root).unwrap();
        assert_eq!(section.enabled, ["ai-model", "mine"]);
        assert!(!section.tables.contains_key("ai-model-2"));
    }

    #[test]
    fn bad_drafts_and_malformed_sections_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        Library::create(dir.path(), "Books", "books").unwrap();
        let root = dir.path();
        for (endpoint, model) in [("localhost:11434", "m"), ("http://localhost:1/v1", " ")] {
            let draft = ProviderDraft::Llm {
                endpoint: endpoint.into(),
                model: model.into(),
                text_chars: 0,
            };
            assert!(add(root, &draft).is_err());
        }
        let path = root.join(META_DIR).join(CONFIG_FILE);
        assert!(!fs::read_to_string(&path).unwrap().contains("[providers"));

        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str("\n[providers]\nenabled = \"openlibrary\"\n");
        fs::write(&path, &text).unwrap();
        assert!(add(root, &ProviderDraft::OpenLibrary).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text, "nothing written");
    }
}
