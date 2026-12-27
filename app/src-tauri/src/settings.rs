//! Reading and writing library settings (`.archivist/library.toml`) through
//! `Library::save_config`, which validates, keeps unknown sections and comments, writes
//! atomically and re-syncs node types on the open library (no reopen needed).

use crate::dto::LibrarySettings;
use archivist_core::{FilingMode, FolderScheme, FolderSchemeKind, Library, LibraryConfig};

type Res<T> = Result<T, String>;

fn mode_id(mode: FilingMode) -> &'static str {
    match mode {
        FilingMode::Move => "move",
        FilingMode::CatalogOnly => "catalog-only",
    }
}

pub fn get(config: &LibraryConfig) -> LibrarySettings {
    LibrarySettings {
        name: config.name.clone(),
        kind: config.kind.clone(),
        levels: config.schema.levels.clone(),
        tag_levels: config.schema.tag_levels.clone(),
        template: config.schema.template.clone(),
        fallback: config.schema.fallback.clone(),
        organize: config.organize.enabled,
        types: config.types.list.clone(),
        hidden_types: config.types.hidden.clone(),
        filing_mode: mode_id(config.filing.mode).to_owned(),
        ignore: config.scan.ignore.clone(),
        watch: config.scan.watch,
        kept_folders: config
            .organize
            .folders
            .iter()
            .filter(|f| f.scheme == FolderSchemeKind::Keep)
            .map(|f| f.path.clone())
            .collect(),
    }
}

fn validate(s: &LibrarySettings) -> Res<FilingMode> {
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
    if let Some(stray) = s.tag_levels.iter().find(|t| !s.levels.contains(t)) {
        return Err(format!(
            "The tag group “{stray}” isn't one of the folder levels."
        ));
    }
    if s.levels.iter().all(|l| s.tag_levels.contains(l)) {
        return Err(
            "Keep at least one folder level that isn't a tag group (like the series).".into(),
        );
    }
    if s.template.trim().is_empty() {
        return Err("The file name template can't be empty.".into());
    }
    if s.fallback.trim().is_empty() {
        return Err("The fallback template can't be empty.".into());
    }
    for pattern in &s.ignore {
        if pattern.trim().is_empty() || globset::Glob::new(pattern.trim()).is_err() {
            return Err(format!("“{pattern}” isn't a valid ignore pattern."));
        }
    }
    match s.filing_mode.as_str() {
        "move" => Ok(FilingMode::Move),
        "catalog-only" => Ok(FilingMode::CatalogOnly),
        other => Err(format!("Unknown filing mode “{other}”.")),
    }
}

fn save_err(e: archivist_core::Error) -> String {
    use archivist_core::Error as E;
    match e {
        E::InvalidTemplate(msg) => format!("The file name template isn't valid ({msg})."),
        E::InvalidGlob(p) => format!("“{p}” isn't a valid ignore pattern."),
        E::Conflict(msg) => format!("These settings couldn't be saved ({msg})."),
        E::InvalidOntology(msg) => format!("These settings couldn't be saved ({msg})."),
        other => format!("Couldn't save the library settings ({other})."),
    }
}

/// Validate `settings` and make them the library's config. `kind` is not changed.
/// Turning organizing on or off suggests places again from what is already known (no file
/// is read), or drops the suggestions.
pub fn save(library: &mut Library, settings: &LibrarySettings) -> Res<()> {
    let mode = validate(settings)?;
    let organize_was = library.config().organize.clone();
    let mut config = library.config().clone();
    config.organize.enabled = settings.organize;
    // Folders with another scheme than keep (none yet) stay as they are.
    config
        .organize
        .folders
        .retain(|f| f.scheme != FolderSchemeKind::Keep);
    config.organize.folders.extend(
        settings
            .kept_folders
            .iter()
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .map(|p| FolderScheme {
                path: p.to_owned(),
                scheme: FolderSchemeKind::Keep,
            }),
    );
    config.types.list.clone_from(&settings.types);
    config.types.hidden.clone_from(&settings.hidden_types);
    config.name = settings.name.trim().to_owned();
    config.schema.levels.clone_from(&settings.levels);
    config.schema.tag_levels.clone_from(&settings.tag_levels);
    config.schema.template = settings.template.trim().to_owned();
    config.schema.fallback = settings.fallback.trim().to_owned();
    config.filing.mode = mode;
    config.scan.watch = settings.watch;
    config.scan.ignore = settings
        .ignore
        .iter()
        .map(|p| p.trim().to_owned())
        .collect();
    library.save_config(config).map_err(save_err)?;
    if library.config().organize != organize_was {
        library.refresh_suggestions().map_err(|e| {
            format!("The settings were saved, but suggestions couldn't be updated ({e}).")
        })?;
    }
    Ok(())
}

/// A new library made in the app starts as a searchable catalog: organizing is opt-in.
pub fn start_without_organizing(library: &mut Library) -> Res<()> {
    let mut config = library.config().clone();
    config.organize.enabled = false;
    library.save_config(config).map_err(save_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use archivist_core::{library::CONFIG_FILE, META_DIR};
    use std::fs;

    #[test]
    fn save_round_trips_and_keeps_unknown_sections() {
        archivist_core::home::isolate_for_tests();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(META_DIR).join(CONFIG_FILE);
        let lib = Library::create(dir.path(), "Comics", "comics").unwrap();
        drop(lib);
        let mut text = fs::read_to_string(&path).unwrap();
        // The comics preset writes `[providers]` itself; a hand edit of it is kept.
        text = text.replace(
            "enabled = [\"metron\", \"comicvine\"]",
            "# keep me\nenabled = [\"metron\"]",
        );
        fs::write(&path, text).unwrap();
        let mut lib = Library::open(dir.path()).unwrap();

        let mut s = get(lib.config());
        assert_eq!(s.filing_mode, "move");
        s.name = "Renamed".into();
        s.filing_mode = "catalog-only".into();
        s.ignore = vec!["**/WIP/**".into()];
        s.levels = vec!["publisher".into()];
        s.template = "{publisher}/{file}".into();
        save(&mut lib, &s).unwrap();
        let again = get(lib.config());
        assert_eq!(again.name, "Renamed");
        drop(lib);

        let lib = Library::open(dir.path()).unwrap();
        let again = get(lib.config());
        assert_eq!(again.name, "Renamed");
        assert_eq!(again.filing_mode, "catalog-only");
        assert_eq!(again.ignore, ["**/WIP/**"]);
        assert_eq!(again.levels, ["publisher"]);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# keep me") && text.contains("metron"));
    }

    #[test]
    fn kept_folders_round_trip() {
        archivist_core::home::isolate_for_tests();
        let dir = tempfile::tempdir().unwrap();
        let mut lib = Library::create(dir.path(), "RPGs", "ttrpg").unwrap();
        let mut settings = get(lib.config());
        assert!(settings.kept_folders.is_empty());
        settings.kept_folders = vec!["Maps/".into(), " Tokens ".into()];
        save(&mut lib, &settings).unwrap();
        assert_eq!(get(lib.config()).kept_folders, ["Maps", "Tokens"]);
        let text = fs::read_to_string(dir.path().join(META_DIR).join(CONFIG_FILE)).unwrap();
        assert!(text.contains("[[organize.folder]]"), "{text}");
        settings.kept_folders.clear();
        save(&mut lib, &settings).unwrap();
        let text = fs::read_to_string(dir.path().join(META_DIR).join(CONFIG_FILE)).unwrap();
        assert!(!text.contains("organize.folder"), "{text}");
    }

    #[test]
    fn rejects_bad_input() {
        archivist_core::home::isolate_for_tests();
        let dir = tempfile::tempdir().unwrap();
        let mut lib = Library::create(dir.path(), "Comics", "comics").unwrap();
        let good = get(lib.config());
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
            LibrarySettings {
                template: "{publisher".into(),
                ..good.clone()
            },
            LibrarySettings {
                kept_folders: vec!["../Elsewhere".into()],
                ..good.clone()
            },
        ] {
            assert!(save(&mut lib, &bad).is_err(), "{bad:?}");
        }
        assert_eq!(get(lib.config()).name, "Comics");
    }
}
