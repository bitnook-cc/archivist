//! A library is a folder with an `.archivist/` directory holding `library.toml`
//! (config + schema) and, from M1 on, the catalog. See design §3.

use crate::{preset::Preset, Error, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Name of the hidden directory that marks a folder as a library.
pub const META_DIR: &str = ".archivist";
/// Config file inside [`META_DIR`].
pub const CONFIG_FILE: &str = "library.toml";
/// Highest `library.toml` format this build understands.
pub const FORMAT: u32 = 1;

/// Contents of `.archivist/library.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryConfig {
    pub format: u32,
    /// Stable id, kept when the folder is moved or synced.
    pub id: String,
    pub name: String,
    /// Preset the library was created from.
    #[serde(rename = "type")]
    pub kind: String,
    pub schema: Schema,
    #[serde(default)]
    pub scan: ScanConfig,
}

/// Folder hierarchy and naming rules (design §5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Schema {
    /// Node types that form the folder hierarchy, outermost first.
    pub levels: Vec<String>,
    /// What a leaf item is called in the UI ("volume", "product", …).
    pub item: String,
    /// Path template rendered for each item's files.
    pub template: String,
    /// Where items with missing levels are placed.
    pub fallback: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScanConfig {
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub ignore: Vec<String>,
}

/// An opened library.
#[derive(Debug, Clone)]
pub struct Library {
    root: PathBuf,
    config: LibraryConfig,
}

impl Library {
    /// Turn `root` (an existing directory) into a new library of type `preset`.
    pub fn create(root: impl AsRef<Path>, name: &str, preset: &str) -> Result<Library> {
        let root = root.as_ref();
        if !root.is_dir() {
            return Err(Error::NotDirectory(root.to_owned()));
        }
        let meta = root.join(META_DIR);
        if meta.join(CONFIG_FILE).exists() {
            return Err(Error::AlreadyLibrary(root.to_owned()));
        }
        let preset = Preset::get(preset)?;
        let config = LibraryConfig {
            format: FORMAT,
            id: uuid::Uuid::new_v4().to_string(),
            name: name.to_owned(),
            kind: preset.id,
            schema: preset.schema,
            scan: ScanConfig {
                extensions: preset.extensions,
                ignore: Vec::new(),
            },
        };
        fs::create_dir_all(&meta)?;
        let text = toml::to_string_pretty(&config).expect("config serializes");
        // Write to a temp file and rename so a crash never leaves a half-written config.
        let tmp = meta.join(format!("{CONFIG_FILE}.tmp"));
        fs::write(&tmp, text)?;
        fs::rename(&tmp, meta.join(CONFIG_FILE))?;
        Ok(Library {
            root: root.to_owned(),
            config,
        })
    }

    /// Open the library rooted at `root`.
    pub fn open(root: impl AsRef<Path>) -> Result<Library> {
        let root = root.as_ref();
        let path = root.join(META_DIR).join(CONFIG_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::NotLibrary(root.to_owned()))
            }
            Err(e) => return Err(e.into()),
        };
        let config: LibraryConfig = toml::from_str(&text)?;
        if config.format > FORMAT {
            return Err(Error::UnsupportedFormat {
                found: config.format,
                supported: FORMAT,
            });
        }
        Ok(Library {
            root: root.to_owned(),
            config,
        })
    }

    /// Walk up from `path` to the nearest enclosing library, if any.
    pub fn find(path: impl AsRef<Path>) -> Option<PathBuf> {
        path.as_ref()
            .ancestors()
            .find(|dir| dir.join(META_DIR).join(CONFIG_FILE).is_file())
            .map(Path::to_owned)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn config(&self) -> &LibraryConfig {
        &self.config
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_then_open_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let created = Library::create(dir.path(), "My Comics", "comics").unwrap();
        let opened = Library::open(dir.path()).unwrap();
        assert_eq!(created.config(), opened.config());
        assert_eq!(opened.config().name, "My Comics");
        assert_eq!(opened.config().kind, "comics");
        assert_eq!(opened.config().schema.levels, ["publisher", "series"]);
    }

    #[test]
    fn create_twice_fails() {
        let dir = tempfile::tempdir().unwrap();
        Library::create(dir.path(), "A", "custom").unwrap();
        let err = Library::create(dir.path(), "B", "custom").unwrap_err();
        assert!(matches!(err, Error::AlreadyLibrary(_)));
    }

    #[test]
    fn open_plain_folder_is_not_a_library() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            Library::open(dir.path()),
            Err(Error::NotLibrary(_))
        ));
    }

    #[test]
    fn newer_format_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        Library::create(dir.path(), "A", "custom").unwrap();
        let path = dir.path().join(META_DIR).join(CONFIG_FILE);
        let text = fs::read_to_string(&path)
            .unwrap()
            .replace("format = 1", "format = 99");
        fs::write(&path, text).unwrap();
        assert!(matches!(
            Library::open(dir.path()),
            Err(Error::UnsupportedFormat { found: 99, .. })
        ));
    }

    #[test]
    fn find_walks_up_to_the_library_root() {
        let dir = tempfile::tempdir().unwrap();
        Library::create(dir.path(), "A", "ttrpg").unwrap();
        let nested = dir.path().join("D&D").join("5e");
        fs::create_dir_all(&nested).unwrap();
        assert_eq!(Library::find(&nested).as_deref(), Some(dir.path()));
    }
}
