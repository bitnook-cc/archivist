//! Reading and writing library settings (`.archivist/library.toml`).
//!
//! The M1 core has no settings-save API and its `LibraryConfig` does not model
//! `[filing]` or `[providers]`, so the shell edits the TOML document in place with
//! `toml_edit`: unknown sections, comments and formatting are preserved, and the file is
//! replaced atomically. The caller reopens the library afterwards so the core picks the
//! new config up (and re-syncs node types for changed levels).
//! TODO(core): `Library::save_config` / a typed `[filing]` section.

use crate::dto::LibrarySettings;
use archivist_core::{library::CONFIG_FILE, LibraryConfig, META_DIR};
use std::{fs, path::Path};
use toml_edit::{value, Array, DocumentMut};

type Res<T> = Result<T, String>;

const FILING_MODES: [&str; 2] = ["move", "catalog-only"];

fn config_path(root: &Path) -> std::path::PathBuf {
    root.join(META_DIR).join(CONFIG_FILE)
}

fn read_doc(root: &Path) -> Res<DocumentMut> {
    let text = fs::read_to_string(config_path(root))
        .map_err(|e| format!("Couldn't read the library settings ({e})."))?;
    text.parse::<DocumentMut>()
        .map_err(|e| format!("The library settings file is damaged ({e})."))
}

pub fn get(root: &Path, config: &LibraryConfig) -> Res<LibrarySettings> {
    let doc = read_doc(root)?;
    let filing_mode = doc
        .get("filing")
        .and_then(|f| f.get("mode"))
        .and_then(|m| m.as_str())
        .filter(|m| FILING_MODES.contains(m))
        .unwrap_or("move")
        .to_owned();
    Ok(LibrarySettings {
        name: config.name.clone(),
        kind: config.kind.clone(),
        levels: config.schema.levels.clone(),
        template: config.schema.template.clone(),
        fallback: config.schema.fallback.clone(),
        filing_mode,
        ignore: config.scan.ignore.clone(),
        // TODO(M7): tag providers.
        providers: Vec::new(),
    })
}

fn validate(s: &LibrarySettings) -> Res<()> {
    if s.name.trim().is_empty() {
        return Err("Please give the library a name.".into());
    }
    if s.levels.is_empty() {
        return Err("Add at least one folder level.".into());
    }
    for (i, level) in s.levels.iter().enumerate() {
        let ok = !level.is_empty()
            && level
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if !ok {
            return Err(format!(
                "“{level}” can't be used as a level name. Use lowercase letters, digits and _."
            ));
        }
        if s.levels[..i].contains(level) {
            return Err(format!("The level “{level}” appears twice."));
        }
    }
    if s.template.trim().is_empty() {
        return Err("The file name template can't be empty.".into());
    }
    if s.fallback.trim().is_empty() {
        return Err("The fallback template can't be empty.".into());
    }
    if !FILING_MODES.contains(&s.filing_mode.as_str()) {
        return Err(format!("Unknown filing mode “{}”.", s.filing_mode));
    }
    for pattern in &s.ignore {
        if pattern.trim().is_empty() || globset::Glob::new(pattern).is_err() {
            return Err(format!("“{pattern}” isn't a valid ignore pattern."));
        }
    }
    Ok(())
}

/// Validate and write `settings` to `library.toml` (atomically).
pub fn save(root: &Path, settings: &LibrarySettings) -> Res<()> {
    validate(settings)?;
    let mut doc = read_doc(root)?;
    doc["name"] = value(settings.name.trim());
    doc["schema"]["levels"] = value(settings.levels.iter().collect::<Array>());
    doc["schema"]["template"] = value(settings.template.trim());
    doc["schema"]["fallback"] = value(settings.fallback.trim());
    doc["filing"]["mode"] = value(settings.filing_mode.as_str());
    doc["scan"]["ignore"] = value(settings.ignore.iter().map(|p| p.trim()).collect::<Array>());
    // Make sure the core will accept what we write before touching the file.
    toml::from_str::<LibraryConfig>(&doc.to_string())
        .map_err(|e| format!("These settings couldn't be saved ({e})."))?;

    let path = config_path(root);
    let tmp = path.with_extension("toml.tmp");
    let write = || -> std::io::Result<()> {
        fs::write(&tmp, doc.to_string())?;
        fs::rename(&tmp, &path)
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Couldn't save the library settings ({e}).")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use archivist_core::Library;

    #[test]
    fn save_round_trips_and_keeps_unknown_sections() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::create(dir.path(), "Comics", "comics").unwrap();
        let path = config_path(dir.path());
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str("\n# keep me\n[providers]\nenabled = [\"metron\"]\n");
        fs::write(&path, text).unwrap();

        let mut s = get(dir.path(), lib.config()).unwrap();
        assert_eq!(s.filing_mode, "move");
        drop(lib);
        s.name = "Renamed".into();
        s.filing_mode = "catalog-only".into();
        s.ignore = vec!["**/WIP/**".into()];
        s.levels = vec!["publisher".into()];
        save(dir.path(), &s).unwrap();

        let lib = Library::open(dir.path()).unwrap();
        let again = get(dir.path(), lib.config()).unwrap();
        assert_eq!(again.name, "Renamed");
        assert_eq!(again.filing_mode, "catalog-only");
        assert_eq!(again.ignore, ["**/WIP/**"]);
        assert_eq!(again.levels, ["publisher"]);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# keep me") && text.contains("metron"));
    }

    #[test]
    fn rejects_bad_input() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::create(dir.path(), "Comics", "comics").unwrap();
        let good = get(dir.path(), lib.config()).unwrap();
        for bad in [
            LibrarySettings {
                name: " ".into(),
                ..good.clone()
            },
            LibrarySettings {
                ignore: vec!["a[".into()],
                ..good.clone()
            },
            LibrarySettings {
                levels: vec!["Publisher".into()],
                ..good.clone()
            },
            LibrarySettings {
                filing_mode: "copy".into(),
                ..good.clone()
            },
        ] {
            assert!(save(dir.path(), &bad).is_err());
        }
    }
}
