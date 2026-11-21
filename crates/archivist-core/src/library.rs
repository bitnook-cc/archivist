//! A library is a folder with an `.archivist/` directory holding `library.toml`
//! (config + schema), the catalog and a lock file. See design §3.

use crate::{
    analyze::{self, AnalysisSink, AnalyzeReport},
    catalog::{Catalog, CATALOG_FILE},
    lock::LibraryLock,
    preset::Preset,
    scan::{self, ProgressSink, ScanReport},
    Error, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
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

/// What a scan includes (`[scan]` in `library.toml`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScanConfig {
    /// File extensions to include (case-insensitive, without the dot); empty = all files.
    #[serde(default)]
    pub extensions: Vec<String>,
    /// Globs to skip. Patterns containing `/` match the whole relative path
    /// (e.g. `**/Scans in progress/**`); others match any file or folder name (`*.tmp`).
    #[serde(default)]
    pub ignore: Vec<String>,
}

/// An opened library. Holds the catalog connection and the exclusive library lock until
/// dropped, so only one `Library` per folder can be open at a time.
#[derive(Debug)]
pub struct Library {
    root: PathBuf,
    config: LibraryConfig,
    catalog: Catalog,
    lock: LibraryLock,
}

/// `meta` table key holding the library id the catalog belongs to.
const META_LIBRARY_ID: &str = "library_id";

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
        let lock = LibraryLock::acquire(&meta)?;
        let text = toml::to_string_pretty(&config).expect("config serializes");
        // Write to a temp file and rename so a crash never leaves a half-written config.
        let tmp = meta.join(format!("{CONFIG_FILE}.tmp"));
        fs::write(&tmp, text)?;
        fs::rename(&tmp, meta.join(CONFIG_FILE))?;
        Self::finish_open(root, config, lock)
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
        let lock = LibraryLock::acquire(&root.join(META_DIR))?;
        Self::finish_open(root, config, lock)
    }

    /// Open (creating or migrating) the catalog once the lock is held.
    fn finish_open(root: &Path, config: LibraryConfig, lock: LibraryLock) -> Result<Library> {
        let mut catalog = Catalog::open(&root.join(META_DIR).join(CATALOG_FILE))?;
        catalog.sync_node_types(&config.schema.levels)?;
        if catalog.meta_get(META_LIBRARY_ID)?.is_none() {
            catalog.meta_set(META_LIBRARY_ID, &config.id)?;
        }
        Ok(Library {
            root: root.to_owned(),
            config,
            catalog,
            lock,
        })
    }

    /// Walk up from `path` to the nearest enclosing library, if any.
    pub fn find(path: impl AsRef<Path>) -> Option<PathBuf> {
        path.as_ref()
            .ancestors()
            .find(|dir| dir.join(META_DIR).join(CONFIG_FILE).is_file())
            .map(Path::to_owned)
    }

    /// The library folder.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The `.archivist/` folder.
    pub fn meta_dir(&self) -> PathBuf {
        self.root.join(META_DIR)
    }

    /// Path of the held lock file.
    pub fn lock_path(&self) -> &Path {
        self.lock.path()
    }

    /// Settings from `library.toml`.
    pub fn config(&self) -> &LibraryConfig {
        &self.config
    }

    /// The catalog (read queries).
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// The catalog, mutably (writes).
    pub fn catalog_mut(&mut self) -> &mut Catalog {
        &mut self.catalog
    }

    /// Scan the library folder and update the catalog (see [`crate::scan`]).
    /// Set `cancel` (typically shared as an `Arc<AtomicBool>`) to stop early.
    pub fn scan(&mut self, progress: &dyn ProgressSink, cancel: &AtomicBool) -> Result<ScanReport> {
        scan::scan(
            &mut self.catalog,
            &self.root,
            &self.config.scan,
            progress,
            cancel,
        )
    }

    /// Known vocabulary of this library's type (empty for types without a preset).
    pub fn seed(&self) -> BTreeMap<String, Vec<crate::preset::SeedNode>> {
        Preset::get(&self.config.kind)
            .map(|preset| preset.seed)
            .unwrap_or_default()
    }

    /// Analyze the library (see [`crate::analyze`]): extract signals, group files into
    /// items, propose ontology nodes and write a suggestion for every undecided item.
    /// Set `cancel` to stop early; a cancelled run writes no suggestions.
    pub fn analyze(
        &mut self,
        progress: &dyn AnalysisSink,
        cancel: &AtomicBool,
    ) -> Result<AnalyzeReport> {
        let seed = self.seed();
        analyze::analyze(
            &mut self.catalog,
            &self.root,
            &self.config.schema,
            &seed,
            progress,
            cancel,
        )
    }

    /// Assign an item by a path of names, outermost first
    /// (`["D&D", "5e", "Adventures", "Curse of Strahd"]`). Missing nodes are created
    /// (confirmed); in product libraries a name past the last node level is the product
    /// title. This is a user correction (see [`Catalog::item_assign`]). Returns the leaf.
    pub fn item_assign_path(
        &mut self,
        uid: &str,
        names: &[&str],
        mut fields: Map<String, Value>,
    ) -> Result<Option<i64>> {
        if self.catalog.item_get(uid)?.is_none() {
            return Err(Error::ItemNotFound(uid.to_owned()));
        }
        let seed = self.seed();
        let (leaf, product) =
            analyze::resolve_user_path(&mut self.catalog, &self.config.schema, &seed, names)?;
        if let Some(product) = product {
            fields.insert("product".into(), Value::from(product.clone()));
            fields.insert("title".into(), Value::from(product));
        }
        self.catalog.item_assign(uid, leaf, &fields)?;
        Ok(leaf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_then_open_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let created = Library::create(dir.path(), "My Comics", "comics")
            .unwrap()
            .config()
            .clone();
        let opened = Library::open(dir.path()).unwrap();
        assert_eq!(&created, opened.config());
        assert_eq!(opened.config().name, "My Comics");
        assert_eq!(opened.config().kind, "comics");
        assert_eq!(opened.config().schema.levels, ["publisher", "series"]);
    }

    #[test]
    fn create_twice_fails() {
        let dir = tempfile::tempdir().unwrap();
        drop(Library::create(dir.path(), "A", "custom").unwrap());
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
        drop(Library::create(dir.path(), "A", "custom").unwrap());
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

#[cfg(test)]
mod lock_tests {
    use super::*;

    #[test]
    fn second_open_fails_while_locked() {
        let dir = tempfile::tempdir().unwrap();
        let first = Library::create(dir.path(), "A", "comics").unwrap();
        assert!(matches!(Library::open(dir.path()), Err(Error::Locked(_))));
        drop(first);
        let reopened = Library::open(dir.path()).unwrap();
        assert!(reopened.lock_path().ends_with("lock"));
    }

    #[test]
    fn create_seeds_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::create(dir.path(), "A", "ttrpg").unwrap();
        assert!(dir.path().join(META_DIR).join(CATALOG_FILE).is_file());
        let id = library.catalog().meta_get(META_LIBRARY_ID).unwrap();
        assert_eq!(id.as_deref(), Some(library.config().id.as_str()));
        assert_eq!(library.catalog().stats().unwrap().items, 0);
    }
}
