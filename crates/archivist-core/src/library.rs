//! A library is a folder with an `.archivist/` directory holding `library.toml`
//! (config + schema), the catalog and a lock file. See design §3.

use crate::{
    analyze::{self, AnalysisSink, AnalyzeReport},
    catalog::{Catalog, CATALOG_FILE},
    filing::{self, FilingReport, FilingSink},
    journal::{self, HistoryEntry, Journal, JournalState},
    lock::LibraryLock,
    plan::{self, Plan, PlanScope},
    preset::Preset,
    scan::{self, ProgressSink, ScanReport},
    sidecar::{self, SidecarReport},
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
    #[serde(default)]
    pub filing: FilingConfig,
}

/// How filing works (`[filing]` in `library.toml`, design §8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilingConfig {
    pub mode: FilingMode,
    /// Drop folder for new files, relative to the root.
    pub inbox: String,
    /// Whether to write `.archivist.json` sidecars next to filed items (design §3).
    pub sidecars: SidecarMode,
}

impl Default for FilingConfig {
    fn default() -> Self {
        FilingConfig {
            mode: FilingMode::Move,
            inbox: "_Inbox".into(),
            sidecars: SidecarMode::Auto,
        }
    }
}

/// See [`Library::location_warning`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LocationWarning {
    /// Inside Dropbox / OneDrive / iCloud Drive.
    SyncFolder,
    /// On a network share.
    NetworkShare,
}

/// `filing.mode`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FilingMode {
    /// Move and rename files to their template paths.
    #[default]
    Move,
    /// Never touch files: the hierarchy exists only in the app (a virtual view).
    CatalogOnly,
}

/// `filing.sidecars`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SidecarMode {
    On,
    Off,
    /// On when the library lives in a sync folder (Dropbox, OneDrive, iCloud Drive).
    #[default]
    Auto,
}

/// Folder names that mark a sync folder for `sidecars = "auto"` (case-insensitive;
/// `OneDrive` also matches `OneDrive - Company`).
const SYNC_FOLDERS: &[&str] = &["dropbox", "onedrive", "icloud drive", "mobile documents"];

impl SidecarMode {
    /// Whether sidecars are written for a library at `root`.
    pub fn enabled_for(self, root: &Path) -> bool {
        match self {
            SidecarMode::On => true,
            SidecarMode::Off => false,
            SidecarMode::Auto => {
                let root = std::path::absolute(root).unwrap_or_else(|_| root.to_owned());
                root.components().any(|c| {
                    let name = c.as_os_str().to_string_lossy().to_lowercase();
                    SYNC_FOLDERS.iter().any(|sync| {
                        name == *sync || (*sync == "onedrive" && name.starts_with("onedrive -"))
                    })
                })
            }
        }
    }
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
/// `meta` key set once sidecars were read into this catalog.
const META_SIDECARS_READ: &str = "sidecars_read";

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
            filing: FilingConfig::default(),
        };
        fs::create_dir_all(&meta)?;
        let lock = LibraryLock::acquire(&meta)?;
        let text = toml::to_string_pretty(&config).expect("config serializes");
        write_atomic(&meta.join(CONFIG_FILE), text.as_bytes())?;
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
        let pending = journal::load_all(&root.join(META_DIR))
            .map(|all| all.iter().filter(|j| j.is_pending()).count())
            .unwrap_or(0);
        if pending > 0 {
            tracing::warn!(
                pending,
                "interrupted filing journals; resume or roll them back"
            );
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

    /// Replace the settings: validate `config`, write it to `library.toml` atomically
    /// (keeping unknown keys, comments and formatting of the file), then use it. The
    /// library id and format cannot change. Node types follow the new levels.
    pub fn save_config(&mut self, mut config: LibraryConfig) -> Result<()> {
        config.id.clone_from(&self.config.id);
        config.format = self.config.format;
        if config.schema.levels.is_empty() || config.schema.template.trim().is_empty() {
            return Err(Error::Conflict(
                "the schema needs at least one level and a template".into(),
            ));
        }
        crate::schema::Template::parse(&config.schema.template)?;
        crate::schema::Template::parse(&config.schema.fallback)?;
        crate::scan::validate_config(&config.scan)?;

        let path = self.meta_dir().join(CONFIG_FILE);
        let current = fs::read_to_string(&path).unwrap_or_default();
        let text = merge_toml(&current, &config)?;
        // Never write what we could not read back.
        let parsed: LibraryConfig = toml::from_str(&text)?;
        debug_assert_eq!(parsed, config);
        write_atomic(&path, text.as_bytes())?;
        self.catalog.sync_node_types(&config.schema.levels)?;
        self.config = config;
        Ok(())
    }

    /// Scan the library folder and update the catalog (see [`crate::scan`]).
    /// Set `cancel` (typically shared as an `Arc<AtomicBool>`) to stop early.
    ///
    /// The first completed scan of a catalog also restores decisions from sidecars
    /// (`ScanReport::restored`), so a lost catalog is rebuilt by rescanning.
    pub fn scan(&mut self, progress: &dyn ProgressSink, cancel: &AtomicBool) -> Result<ScanReport> {
        let mut report = scan::scan(
            &mut self.catalog,
            &self.root,
            &self.config.scan,
            progress,
            cancel,
            false,
        )?;
        if !report.cancelled && self.catalog.meta_get(META_SIDECARS_READ)?.is_none() {
            let sidecars = self.rebuild_from_sidecars()?;
            report.restored = sidecars.restored;
            report.errors.extend(sidecars.errors);
            self.catalog.meta_set(META_SIDECARS_READ, "1")?;
        }
        Ok(report)
    }

    /// Scan like [`Library::scan`], but mark vanished files missing even when most of
    /// the library vanished at once (after the user confirmed a
    /// [`ScanReport::suspicious_vanish`]).
    pub fn scan_confirm_missing(
        &mut self,
        progress: &dyn ProgressSink,
        cancel: &AtomicBool,
    ) -> Result<ScanReport> {
        scan::scan(
            &mut self.catalog,
            &self.root,
            &self.config.scan,
            progress,
            cancel,
            true,
        )
    }

    /// Why this library's location needs care, if it does: a sync folder (sidecars
    /// matter, conflicts possible) or a network share (no WAL; slower, less safe).
    pub fn location_warning(&self) -> Option<LocationWarning> {
        let root = std::path::absolute(&self.root).unwrap_or_else(|_| self.root.clone());
        if crate::catalog::is_network_path(&root) {
            Some(LocationWarning::NetworkShare)
        } else if SidecarMode::Auto.enabled_for(&root) {
            Some(LocationWarning::SyncFolder)
        } else {
            None
        }
    }

    /// Build a filing plan (see [`crate::plan`]).
    pub fn plan(&self, scope: &PlanScope) -> Result<Plan> {
        let root = std::path::absolute(&self.root).unwrap_or_else(|_| self.root.clone());
        plan::plan_build(&self.catalog, &self.config, &root, scope)
    }

    /// Apply a plan (see [`crate::filing`]). Set `cancel` to stop after the current
    /// move; the journal then stays pending and can be resumed.
    pub fn apply(
        &mut self,
        plan: &Plan,
        progress: &dyn FilingSink,
        cancel: &AtomicBool,
    ) -> Result<FilingReport> {
        filing::apply(self, plan, progress, cancel)
    }

    /// Undo an applied plan by id.
    pub fn undo(
        &mut self,
        id: &str,
        progress: &dyn FilingSink,
        cancel: &AtomicBool,
    ) -> Result<FilingReport> {
        filing::undo(self, id, progress, cancel)
    }

    /// The most recent plan that can be undone.
    pub fn last_undoable(&self) -> Result<Option<String>> {
        Ok(journal::load_all(&self.meta_dir())?
            .into_iter()
            .find(|j| j.state == JournalState::Complete)
            .map(|j| j.id))
    }

    /// Journals of interrupted applies or undos, newest first. Offer each for
    /// [`Library::journal_resume`] or [`Library::journal_rollback`].
    pub fn pending_journals(&self) -> Result<Vec<HistoryEntry>> {
        Ok(filing::pending_journals(self)?
            .iter()
            .map(Journal::history_entry)
            .collect())
    }

    /// Finish an interrupted apply or undo.
    pub fn journal_resume(
        &mut self,
        id: &str,
        progress: &dyn FilingSink,
        cancel: &AtomicBool,
    ) -> Result<FilingReport> {
        filing::resume(self, id, progress, cancel)
    }

    /// Reverse an interrupted apply or undo.
    pub fn journal_rollback(
        &mut self,
        id: &str,
        progress: &dyn FilingSink,
        cancel: &AtomicBool,
    ) -> Result<FilingReport> {
        filing::rollback(self, id, progress, cancel)
    }

    /// Applied plans, newest first.
    pub fn history_list(&self) -> Result<Vec<HistoryEntry>> {
        Ok(journal::load_all(&self.meta_dir())?
            .iter()
            .map(Journal::history_entry)
            .collect())
    }

    /// Restore decisions from `.archivist.json` sidecars onto scanned content (see
    /// [`crate::sidecar`]). Run automatically after the first scan of a new catalog.
    pub fn rebuild_from_sidecars(&mut self) -> Result<SidecarReport> {
        let root = std::path::absolute(&self.root).unwrap_or_else(|_| self.root.clone());
        sidecar::rebuild_from_sidecars(&mut self.catalog, &root)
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

/// Write `bytes` to `path` via a synced temp file and a rename, so a crash never leaves
/// a half-written file.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut tmp_name = path.file_name().unwrap_or_default().to_owned();
    tmp_name.push(".tmp");
    let tmp = path.with_file_name(tmp_name);
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)?;
        crate::filing::fsops::sync_dir(path.parent().unwrap_or(Path::new(".")));
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(result?)
}

/// `current` (the existing `library.toml`) with every value of `config` written into
/// it. Values that did not change keep their formatting; keys `config` does not model
/// (e.g. `[providers]`) and comments are kept.
fn merge_toml(current: &str, config: &LibraryConfig) -> Result<String> {
    use toml_edit::{DocumentMut, Item};
    let fresh: DocumentMut = toml::to_string_pretty(config)
        .expect("config serializes")
        .parse()
        .expect("serialized config parses");
    let Ok(mut doc) = current.parse::<DocumentMut>() else {
        return Ok(fresh.to_string());
    };
    fn same(a: &Item, b: &Item) -> bool {
        // Compare values, not formatting.
        let strip = |item: &Item| {
            let mut doc = DocumentMut::new();
            doc["v"] = item.clone();
            toml::from_str::<toml::Value>(&doc.to_string()).ok()
        };
        strip(a) == strip(b)
    }
    for (key, item) in fresh.iter() {
        match (item, doc.get_mut(key)) {
            (Item::Table(table), Some(Item::Table(existing))) => {
                for (sub, value) in table.iter() {
                    let unchanged = existing.get(sub).is_some_and(|old| same(old, value));
                    if !unchanged {
                        existing.insert(sub, value.clone());
                    }
                }
                let stale: Vec<String> = existing
                    .iter()
                    .filter(|(sub, old)| !table.contains_key(sub) && !old.is_table_like())
                    .map(|(sub, _)| sub.to_owned())
                    .collect();
                // Keys the config models but no longer has (none today; keeps it exact).
                for sub in stale {
                    if is_modelled(key, &sub) {
                        existing.remove(&sub);
                    }
                }
            }
            (_, Some(existing)) => {
                if !same(existing, item) {
                    *existing = item.clone();
                }
            }
            (_, None) => {
                doc.insert(key, item.clone());
            }
        }
    }
    Ok(doc.to_string())
}

/// Whether `table.key` is a field of [`LibraryConfig`] (as opposed to a key we do not
/// know and must keep).
fn is_modelled(table: &str, key: &str) -> bool {
    matches!(
        (table, key),
        ("schema", "levels" | "item" | "template" | "fallback")
            | ("scan", "extensions" | "ignore")
            | ("filing", "mode" | "inbox" | "sidecars")
    )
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
    fn old_config_without_filing_parses() {
        let text = r#"
format = 1
id = "x"
name = "Old"
type = "comics"

[schema]
levels = ["publisher", "series"]
item = "volume"
template = "{publisher}/{series}/{series} v{volume:02}.{ext}"
fallback = "_Unsorted/{original_path}"
"#;
        let config: LibraryConfig = toml::from_str(text).unwrap();
        assert_eq!(config.filing, FilingConfig::default());
        assert_eq!(config.filing.mode, FilingMode::Move);
        let partial: FilingConfig = toml::from_str("mode = \"catalog-only\"").unwrap();
        assert_eq!(partial.mode, FilingMode::CatalogOnly);
        assert_eq!(partial.inbox, "_Inbox");
    }

    #[test]
    fn save_config_keeps_comments_and_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = Library::create(dir.path(), "A", "comics").unwrap();
        let path = dir.path().join(META_DIR).join(CONFIG_FILE);
        let text = fs::read_to_string(&path).unwrap();
        let text = text.replace("[schema]", "# my schema notes\n[schema]")
            + "\n[providers]\nenabled = [\"metron\"]\n";
        fs::write(&path, text).unwrap();

        let mut config = library.config().clone();
        config.name = "Renamed".into();
        config.filing.mode = FilingMode::CatalogOnly;
        config.schema.levels = vec!["publisher".into(), "series".into(), "arc".into()];
        config.id = "ignored".into();
        library.save_config(config).unwrap();

        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("# my schema notes"), "{saved}");
        assert!(saved.contains("enabled = [\"metron\"]"), "{saved}");
        assert!(saved.contains("mode = \"catalog-only\""), "{saved}");
        drop(library);
        let reopened = Library::open(dir.path()).unwrap();
        assert_eq!(reopened.config().name, "Renamed");
        assert_ne!(reopened.config().id, "ignored");
        assert_eq!(reopened.config().schema.levels.len(), 3);

        let mut bad = reopened.config().clone();
        bad.schema.template = "{publisher".into();
        let mut reopened = reopened;
        assert!(reopened.save_config(bad).is_err());
    }

    #[test]
    fn sidecars_auto_detects_sync_folders() {
        assert!(SidecarMode::Auto.enabled_for(Path::new("/Users/me/Dropbox/Comics")));
        assert!(SidecarMode::Auto.enabled_for(Path::new("C:/Users/me/OneDrive - Acme/Books")));
        assert!(SidecarMode::Auto.enabled_for(Path::new(
            "/Users/me/Library/Mobile Documents/com~apple~CloudDocs/RPG"
        )));
        assert!(!SidecarMode::Auto.enabled_for(Path::new("/Users/me/Documents/Comics")));
        assert!(SidecarMode::On.enabled_for(Path::new("/x")));
        assert!(!SidecarMode::Off.enabled_for(Path::new("/Users/me/Dropbox")));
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
