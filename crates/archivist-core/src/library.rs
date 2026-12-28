//! A library is a folder with an `.archivist/` directory holding `library.toml`
//! (config + schema), the catalog and a lock file. See design §3.

use crate::{
    analyze::{self, AnalysisSink, AnalyzeReport},
    backup::BackupInfo,
    catalog::{Catalog, CATALOG_FILE},
    filing::{self, FilingReport, FilingSink},
    folders::{self, FolderConfig, Roots},
    journal::{self, HistoryEntry, Journal, JournalState},
    lock::LibraryLock,
    plan::{self, Plan, PlanScope},
    preset::Preset,
    providers::{ProviderEnv, ProviderReport, ProviderScope, ProviderSink},
    read_only::ReadOnlyLibrary,
    review::AssignOptions,
    scan::{self, ProgressSink, ScanReport},
    stamp::{self, StampGuard, StampHandle},
    thumbs::{Cached, RenderConfig, ThumbReport, ThumbSink, ThumbSize, ThumbSource, Thumbs},
    ContentHash, Error, Result,
};
use rusqlite::OptionalExtension;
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
    pub organize: OrganizeConfig,
    #[serde(default)]
    pub types: TypesConfig,
    #[serde(default)]
    pub filing: FilingConfig,
    #[serde(default)]
    pub backups: BackupConfig,
    /// Additional folders (`[[folders]]`, see [`crate::folders`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<FolderConfig>,
}

/// How Archivist finds out what items are (`[organize]` in `library.toml`). It always does,
/// whether files are moved ([`FilingMode`]) or not. Libraries from before that could turn it
/// off (`enabled = false`): they are read as [`FilingMode::CatalogOnly`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OrganizeConfig {
    /// Accept a match by itself when it is sure and a look-up service or the file's own
    /// details name it (see [`crate::analyze`]); off: every suggestion waits for the user.
    pub automatic: bool,
    /// Folders organized another way than the library's schema (`[[organize.folder]]`):
    /// the deepest one around an item's file decides.
    #[serde(rename = "folder", skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<FolderScheme>,
}

/// A folder of the library with its own way of being organized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderScheme {
    /// The folder, relative to the library root (`Maps`, `Art/Tokens`).
    pub path: String,
    pub scheme: FolderSchemeKind,
}

/// How a [`FolderScheme`]'s items are organized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FolderSchemeKind {
    /// Left as they are: catalogued, typed and tagged, but never given a place, never
    /// in review or Unsorted, never moved (item status `kept`).
    Keep,
}

impl OrganizeConfig {
    /// The scheme of the deepest folder around `path` (a library-relative file or
    /// folder path) that has one; `None`: the library's schema.
    pub fn folder_scheme(&self, path: &str) -> Option<FolderSchemeKind> {
        let path = folder_key(path);
        self.folders
            .iter()
            .filter(|f| {
                let folder = folder_key(&f.path);
                !folder.is_empty()
                    && (path == folder
                        || path
                            .strip_prefix(&folder)
                            .is_some_and(|rest| rest.starts_with('/')))
            })
            .max_by_key(|f| folder_key(&f.path).len())
            .map(|f| f.scheme)
    }

    /// Whether the item at `path` is left as it is ([`FolderSchemeKind::Keep`]).
    pub fn keeps(&self, path: &str) -> bool {
        self.folder_scheme(path) == Some(FolderSchemeKind::Keep)
    }
}

/// A path compared folder by folder: `/` separators, no leading or trailing ones, NFC,
/// case ignored (Windows and macOS folders are).
fn folder_key(path: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    path.replace('\\', "/")
        .split('/')
        .filter(|c| !c.is_empty() && *c != ".")
        .collect::<Vec<_>>()
        .join("/")
        .nfc()
        .collect::<String>()
        .to_lowercase()
}

/// The kinds of item this library holds (`[types]` in `library.toml`): a closed list, so
/// every item has one of them or none ([`crate::tags::TYPE`]). Archivist sets the obvious
/// ones from names (a `Maps/` folder is a Map), the assistant and the user the rest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TypesConfig {
    /// The types, in display order (from the preset, plus the user's own).
    pub list: Vec<String>,
    /// Types left out of the library's lists unless asked for (Map, Token).
    pub hidden: Vec<String>,
}

impl Default for OrganizeConfig {
    fn default() -> Self {
        OrganizeConfig {
            automatic: true,
            folders: Vec::new(),
        }
    }
}

/// Automatic catalog snapshots (`[backups]` in `library.toml`, see [`crate::backup`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupConfig {
    /// Snapshots to keep; 0 turns snapshots off.
    pub keep: usize,
}

impl Default for BackupConfig {
    fn default() -> Self {
        BackupConfig {
            keep: crate::backup::DEFAULT_KEEP,
        }
    }
}

/// How to open a library ([`Library::open_with`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenOptions {
    /// Open even though another machine's stamp says it has the library open
    /// ([`Error::OpenElsewhere`]): for when that machine crashed or the sync is behind.
    pub force: bool,
}

/// Something about an open library the user should know (see [`Library::warnings`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum LibraryWarning {
    /// Inside Dropbox / OneDrive / iCloud Drive: open it from one machine at a time.
    SyncFolder,
    /// On a network share (no WAL; slower, less safe).
    NetworkShare,
    /// A sync client's conflict copy of the catalog in `.archivist/` (file name).
    ConflictCopy { file: String },
    /// Another machine's stale stamp was taken over (or overridden with `force`).
    TookOver { host: String, since: i64 },
    /// The previous session on this machine did not close cleanly.
    NotClosedCleanly,
    /// The snapshot taken on open failed (full disk, a sync client holding a file);
    /// the library opened anyway.
    SnapshotFailed { detail: String },
    /// A restore was interrupted last time and has been finished or undone.
    RestoreRecovered,
}

impl std::fmt::Display for LibraryWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LibraryWarning::SyncFolder => f.write_str(
                "this library is in a sync folder: open it on one computer at a time, and \
                 let the sync finish before opening it elsewhere",
            ),
            LibraryWarning::NetworkShare => f.write_str(
                "this library is on a network share: it works, but more slowly and with \
                 less protection against interruptions",
            ),
            LibraryWarning::ConflictCopy { file } => write!(
                f,
                "the sync client left a conflict copy of the catalog: .archivist/{file} \
                 (changes made on another computer may be in it)"
            ),
            LibraryWarning::TookOver { host, .. } => write!(
                f,
                "{host} had this library open but has not been seen recently; it was taken over"
            ),
            LibraryWarning::NotClosedCleanly => {
                f.write_str("the library was not closed cleanly last time")
            }
            LibraryWarning::SnapshotFailed { detail } => write!(
                f,
                "the automatic catalog snapshot could not be taken ({detail})"
            ),
            LibraryWarning::RestoreRecovered => {
                f.write_str("a restore was interrupted last time; it has been completed or undone")
            }
        }
    }
}

/// How filing works (`[filing]` in `library.toml`, design §8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilingConfig {
    pub mode: FilingMode,
    /// Drop folder for new files, relative to the root.
    pub inbox: String,
}

impl Default for FilingConfig {
    fn default() -> Self {
        FilingConfig {
            mode: FilingMode::Move,
            inbox: "_Inbox".into(),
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

/// Folder names that mark a sync client's folder (case-insensitive; `OneDrive` also
/// matches `OneDrive - Company`).
const SYNC_FOLDERS: &[&str] = &["dropbox", "onedrive", "icloud drive", "mobile documents"];

/// Whether `root` lies inside a sync client's folder (Dropbox, OneDrive, iCloud Drive),
/// as far as its path shows.
pub fn is_sync_folder(root: &Path) -> bool {
    let root = std::path::absolute(root).unwrap_or_else(|_| root.to_owned());
    root.components().any(|c| {
        let name = c.as_os_str().to_string_lossy().to_lowercase();
        SYNC_FOLDERS
            .iter()
            .any(|sync| name == *sync || (*sync == "onedrive" && name.starts_with("onedrive -")))
    })
}

/// Why a library at `root` needs care, if it does (see [`Library::location_warning`]).
pub(crate) fn location_warning(root: &Path) -> Option<LocationWarning> {
    let root = std::path::absolute(root).unwrap_or_else(|_| root.to_owned());
    if crate::catalog::is_network_path(&root) {
        Some(LocationWarning::NetworkShare)
    } else if is_sync_folder(&root) {
        Some(LocationWarning::SyncFolder)
    } else {
        None
    }
}

/// Folder hierarchy and naming rules (design §5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Schema {
    /// Folder levels, outermost first: node types that form the hierarchy (places),
    /// and tag groups listed in `tag_levels`.
    pub levels: Vec<String>,
    /// Levels that are tag groups (facets, design §4.2) rather than places: their
    /// folder is the item's primary tag of that group ([`crate::tags::primary_tags`]),
    /// and an item without one skips the folder. Analysis never proposes them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tag_levels: Vec<String>,
    /// What a leaf item is called in the UI ("volume", "product", …).
    pub item: String,
    /// Path template rendered for each item's files.
    pub template: String,
    /// Where items with missing levels are placed.
    pub fallback: String,
}

impl Schema {
    /// The levels that are places in the hierarchy (node levels): `levels` without
    /// the tag levels.
    pub fn node_levels(&self) -> Vec<String> {
        self.levels
            .iter()
            .filter(|l| !self.tag_levels.contains(l))
            .cloned()
            .collect()
    }
}

/// What a scan includes (`[scan]` in `library.toml`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanConfig {
    /// File extensions to include (case-insensitive, without the dot); empty = all files.
    #[serde(default)]
    pub extensions: Vec<String>,
    /// Globs to skip. Patterns containing `/` match the whole relative path
    /// (e.g. `**/Scans in progress/**`); others match any file or folder name (`*.tmp`).
    #[serde(default)]
    pub ignore: Vec<String>,
    /// The app watches the library's folders while it is open, and scans by itself when
    /// something changed.
    #[serde(default = "yes")]
    pub watch: bool,
}

fn yes() -> bool {
    true
}

impl Default for ScanConfig {
    fn default() -> ScanConfig {
        ScanConfig {
            extensions: Vec::new(),
            ignore: Vec::new(),
            watch: true,
        }
    }
}

/// An opened library. Holds the catalog connection, the exclusive library lock and this
/// machine's stamp (see [`crate::stamp`]) until dropped, so only one `Library` per
/// folder can be open at a time, and one machine at a time.
#[derive(Debug)]
pub struct Library {
    root: PathBuf,
    /// `root` and the additional folders, as they are on this computer.
    roots: Roots,
    config: LibraryConfig,
    catalog: Catalog,
    /// Dropped after `catalog` (field order): the stamp goes after the last write.
    stamp: StampGuard,
    lock: LibraryLock,
    /// `Catalog::total_changes` right after opening: more means this session wrote.
    baseline: u64,
    warnings: Vec<LibraryWarning>,
    snapshot: Option<BackupInfo>,
    /// An interrupted Organize journal or an unusable journal file, if any (journals
    /// are only written through this handle, which holds the lock, so it is refreshed
    /// after each filing call).
    organize_pending: Option<journal::Blocker>,
    /// PDF helper for covers, details and text excerpts ([`Library::set_renderer`]).
    renderer: Option<RenderConfig>,
}

impl Drop for Library {
    fn drop(&mut self) {
        // Snapshots are skipped while the change counter stays the same.
        if self.catalog.total_changes() > self.baseline {
            if let Err(e) = self.catalog.bump_change_counter() {
                tracing::warn!(%e, "could not record catalog changes");
            }
        }
        // In a sync folder, leave one consistent file behind for the sync client.
        if self.warnings.contains(&LibraryWarning::SyncFolder) {
            if let Err(e) =
                self.catalog
                    .conn()
                    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            {
                tracing::warn!(%e, "could not checkpoint the catalog");
            }
        }
    }
}

/// `meta` table key holding the library id the catalog belongs to.
pub(crate) const META_LIBRARY_ID: &str = "library_id";

/// Read and parse `library.toml` of the library at `root`.
pub(crate) fn read_config(root: &Path) -> Result<LibraryConfig> {
    let path = root.join(META_DIR).join(CONFIG_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::NotLibrary(root.to_owned()))
        }
        Err(e) => return Err(e.into()),
    };
    let mut config: LibraryConfig = toml::from_str(&text)?;
    let table = text.parse::<toml::Table>().unwrap_or_default();
    // Organizing could be turned off: files stay where they are. The key goes with the next
    // save (`is_modelled`), so a mode chosen later counts.
    if table.get("organize").and_then(|o| o.get("enabled")) == Some(&toml::Value::Boolean(false)) {
        config.filing.mode = FilingMode::CatalogOnly;
    }
    // A video library from before 0.4 lacks a type of subtitles.
    let extensions = &mut config.scan.extensions;
    let has = |ext: &str| {
        extensions
            .iter()
            .any(|e| e.trim_start_matches('.').eq_ignore_ascii_case(ext))
    };
    if matches!(config.kind.as_str(), "movies" | "tv") && has("sup") && !has("smi") {
        extensions.push("smi".into());
    }
    // A library from before item types (no `[types]` section) has its preset's types.
    let has_types = table.contains_key("types");
    if !has_types {
        if let Ok(preset) = Preset::get(&config.kind) {
            config.types.list = preset.types;
        }
    }
    if config.format > FORMAT {
        return Err(Error::UnsupportedFormat {
            found: config.format,
            supported: FORMAT,
        });
    }
    Ok(config)
}

/// The library id in `library.toml` of the library at `root`.
pub(crate) fn read_library_id(root: &Path) -> Result<String> {
    read_config(root).map(|c| c.id)
}

/// What [`claim_stamp`] found and holds.
#[derive(Debug)]
pub(crate) struct Claim {
    pub guard: StampGuard,
    pub warnings: Vec<LibraryWarning>,
    /// Our own stamp was there: the last session on this machine did not close cleanly.
    pub unclean: bool,
}

/// Check the machine stamp in `meta` and put ours in its place (with the library lock
/// held): another machine's fresh stamp refuses with [`Error::OpenElsewhere`] unless
/// `options.force`. Shared by opening and restoring (review C25), so every catalog
/// writer takes the same ownership.
pub(crate) fn claim_stamp(meta: &Path, options: OpenOptions) -> Result<Claim> {
    let now = journal::unix_now();
    let mut warnings = Vec::new();
    let mut unclean = false;
    if let Some(stamp) = stamp::read(meta) {
        if stamp.is_this_machine() {
            unclean = true;
            warnings.push(LibraryWarning::NotClosedCleanly);
        } else if stamp.is_fresh(now) && !options.force {
            return Err(Error::OpenElsewhere {
                host: stamp.host,
                since: stamp.heartbeat,
            });
        } else {
            warnings.push(LibraryWarning::TookOver {
                host: stamp.host,
                since: stamp.heartbeat,
            });
        }
    }
    Ok(Claim {
        guard: StampGuard::new(meta, now)?,
        warnings,
        unclean,
    })
}

/// How [`Library::finish_open`] treats a missing catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MissingCatalog {
    /// [`Error::CatalogMissing`] (a plain open).
    Refuse,
    /// Create an empty one ([`Library::create`], [`Library::open_new_catalog`]).
    Create,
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
        if let Some(other) = folders::owner_of(root) {
            return Err(Error::Conflict(format!(
                "this folder is part of the library at {}",
                other.display()
            )));
        }
        let preset = Preset::get(preset)?;
        let config = LibraryConfig {
            format: FORMAT,
            id: uuid::Uuid::new_v4().to_string(),
            name: name.to_owned(),
            kind: preset.id,
            schema: preset.schema,
            scan: ScanConfig {
                watch: true,
                extensions: preset.extensions,
                ignore: preset.ignore,
            },
            organize: OrganizeConfig::default(),
            types: TypesConfig {
                list: preset.types,
                hidden: Vec::new(),
            },
            filing: FilingConfig::default(),
            backups: BackupConfig::default(),
            folders: Vec::new(),
        };
        fs::create_dir_all(&meta)?;
        let lock = LibraryLock::acquire(&meta)?;
        let mut text = toml::to_string_pretty(&config).expect("config serializes");
        if let Some(providers) = preset.providers {
            let mut section = toml::Table::new();
            section.insert("providers".into(), toml::Value::Table(providers));
            text.push('\n');
            text.push_str(&toml::to_string(&section).expect("providers serialize"));
        }
        write_atomic(&meta.join(CONFIG_FILE), text.as_bytes())?;
        Self::finish_open(
            root,
            config,
            lock,
            OpenOptions::default(),
            MissingCatalog::Create,
        )
    }

    /// Open the library rooted at `root`. Fails with [`Error::OpenElsewhere`] while
    /// another machine has it open, with [`Error::CatalogDamaged`] when the catalog
    /// fails its integrity check, and with [`Error::CatalogMissing`] when it is not
    /// there (offer [`crate::backup::restore`] for both). Opening never creates a
    /// catalog: only [`Library::create`] and [`Library::open_new_catalog`] do.
    pub fn open(root: impl AsRef<Path>) -> Result<Library> {
        Self::open_with(root, OpenOptions::default())
    }

    /// [`Library::open`] with options (e.g. `force` to override another machine's
    /// stamp).
    pub fn open_with(root: impl AsRef<Path>, options: OpenOptions) -> Result<Library> {
        Self::open_inner(root.as_ref(), options, MissingCatalog::Refuse)
    }

    /// Open the library at `root` for reading only, without the library lock or a
    /// machine stamp, so it works while the app (or another command) has the library
    /// open. See [`ReadOnlyLibrary::open`].
    pub fn open_read_only(root: impl AsRef<Path>) -> Result<ReadOnlyLibrary> {
        ReadOnlyLibrary::open(root)
    }

    /// Open the library at `root`, starting a new, empty catalog if it has none: what
    /// the user chooses after [`Error::CatalogMissing`] when no snapshot will do. The
    /// new catalog gets its own lineage, so the old snapshots are never pruned by it.
    pub fn open_new_catalog(root: impl AsRef<Path>, options: OpenOptions) -> Result<Library> {
        Self::open_inner(root.as_ref(), options, MissingCatalog::Create)
    }

    fn open_inner(root: &Path, options: OpenOptions, missing: MissingCatalog) -> Result<Library> {
        let config = read_config(root)?;
        let lock = LibraryLock::acquire(&root.join(META_DIR))?;
        Self::finish_open(root, config, lock, options, missing)
    }

    /// Once the lock is held: check and take over the machine stamp, finish an
    /// interrupted restore, check the catalog and which library it belongs to, snapshot
    /// it, then open (migrating) it. A missing catalog is created only when `missing`
    /// says so.
    fn finish_open(
        root: &Path,
        config: LibraryConfig,
        lock: LibraryLock,
        options: OpenOptions,
        missing: MissingCatalog,
    ) -> Result<Library> {
        let meta = root.join(META_DIR);
        let Claim {
            guard: stamp,
            mut warnings,
            unclean,
        } = claim_stamp(&meta, options)?;
        if crate::backup::finish_interrupted(&meta)? {
            warnings.push(LibraryWarning::RestoreRecovered);
        }
        let catalog_path = meta.join(CATALOG_FILE);
        let created = !catalog_path.exists();
        let mut snapshot = None;
        if created {
            if missing == MissingCatalog::Refuse {
                return Err(Error::CatalogMissing { path: catalog_path });
            }
        } else {
            let facts = crate::backup::inspect(&catalog_path)?;
            if facts.library_id.is_some_and(|id| id != config.id) {
                return Err(Error::WrongCatalog { path: catalog_path });
            }
            match crate::backup::snapshot(&meta, config.backups.keep, unclean) {
                Ok(taken) => snapshot = taken,
                Err(e) => {
                    tracing::warn!(%e, "could not snapshot the catalog");
                    warnings.push(LibraryWarning::SnapshotFailed {
                        detail: e.to_string(),
                    });
                }
            }
        }
        let mut catalog = Catalog::open(&catalog_path)?;
        if catalog.meta_get(META_LIBRARY_ID)?.is_none() {
            catalog.meta_set(META_LIBRARY_ID, &config.id)?;
        }
        if catalog.meta_get(crate::backup::META_LINEAGE)?.is_none() {
            let lineage = uuid::Uuid::new_v4().simple().to_string();
            catalog.meta_set(crate::backup::META_LINEAGE, &lineage[..12])?;
            if !created {
                catalog.meta_set(crate::backup::META_LINEAGE_LEGACY, "1")?;
            }
        }
        catalog.sync_node_types(&config.schema.node_levels())?;
        if let Ok(preset) = Preset::get(&config.kind) {
            crate::tags::seed_facets(catalog.conn(), &preset.facets)?;
        }
        crate::tags::ensure_type_facet(catalog.conn(), !config.types.list.is_empty())?;
        // A library from before item types: its "Product type" tags become types.
        {
            let mut seed = Preset::get(&config.kind)
                .map(|p| p.seed)
                .unwrap_or_default();
            crate::tags::seed_types(&mut seed, &config.types.list);
            let types = seed.remove(crate::tags::TYPE).unwrap_or_default();
            let tx = catalog.conn_mut().transaction()?;
            crate::tags::fold_product_type(&tx, &types)?;
            tx.commit()?;
        }
        let absolute = std::path::absolute(root).unwrap_or_else(|_| root.to_owned());
        if crate::catalog::is_network_path(&absolute) {
            warnings.push(LibraryWarning::NetworkShare);
        } else if is_sync_folder(&absolute) {
            warnings.push(LibraryWarning::SyncFolder);
        }
        warnings.extend(
            stamp::conflict_copies(&meta)
                .into_iter()
                .map(|file| LibraryWarning::ConflictCopy { file }),
        );
        let blocker = journal_blocker(&meta);
        if let Some(blocker) = &blocker {
            tracing::warn!(
                ?blocker,
                "interrupted or unreadable filing journal; resume or roll it back"
            );
        }
        let baseline = catalog.total_changes();
        Ok(Library {
            root: root.to_owned(),
            roots: Roots::of(root, &config),
            config,
            catalog,
            stamp,
            lock,
            baseline,
            warnings,
            snapshot,
            organize_pending: blocker,
            renderer: None,
        })
    }

    /// Refresh this machine's stamp now (see [`crate::stamp`]). The core already does
    /// this on its own thread every [`crate::stamp::HEARTBEAT_EVERY`] while the library
    /// is open. Fails with [`Error::TakenOver`] once another machine took it over.
    pub fn heartbeat(&mut self) -> Result<()> {
        self.stamp.handle().heartbeat()
    }

    /// [`Error::TakenOver`] once another machine has taken this library over (review
    /// C27); every write operation of `Library` checks this first. Callers that write
    /// through [`Library::catalog_mut`] should check it too.
    pub fn ensure_owner(&self) -> Result<()> {
        self.stamp.handle().ensure_owner()
    }

    /// A handle to this machine's stamp that needs no library lock: to refresh it on
    /// an app's own timer, or to check ownership, while a long scan, analysis or filing
    /// holds the `Library` (see [`StampHandle`]).
    pub fn stamp_handle(&self) -> StampHandle {
        self.stamp.handle()
    }

    /// What the user should know about this library, found when it was opened: its
    /// location (sync folder, network share), conflict copies of the catalog left by a
    /// sync client, a taken-over stamp, an unclean last close. Show them on create and
    /// open.
    pub fn warnings(&self) -> &[LibraryWarning] {
        &self.warnings
    }

    /// Catalog snapshots, newest first (see [`crate::backup`]).
    pub fn backups(&self) -> Result<Vec<BackupInfo>> {
        crate::backup::list(&self.root)
    }

    /// The snapshot taken when this library was opened, if one was.
    pub fn opened_snapshot(&self) -> Option<&BackupInfo> {
        self.snapshot.as_ref()
    }

    /// Close the library, replace its catalog with snapshot `id` and open it again
    /// (see [`crate::backup::restore`]; when the catalog cannot be opened at all, call
    /// that directly). Scan afterwards to reconcile the files.
    pub fn restore_backup(self, id: &str) -> Result<Library> {
        let root = self.root.clone();
        drop(self);
        crate::backup::restore(&root, id)?;
        Library::open(root)
    }

    /// Walk up from `path` (relative paths are taken from the current directory) to
    /// the nearest enclosing library, if any.
    pub fn find(path: impl AsRef<Path>) -> Option<PathBuf> {
        // `absolute` keeps `.` and `..` on Unix: resolve them lexically, so
        // `organize ../Other` run inside a library never means that library (C33/C11).
        let input = std::path::absolute(path.as_ref()).ok()?;
        let mut path = PathBuf::new();
        for part in input.components() {
            match part {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    path.pop();
                }
                other => path.push(other),
            }
        }
        path.ancestors()
            .find(|dir| dir.join(META_DIR).join(CONFIG_FILE).is_file())
            .map(Path::to_owned)
    }

    /// The library folder.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The library folder and the additional ones, for turning catalog paths into real
    /// ones (see [`crate::folders`]).
    pub fn roots(&self) -> &Roots {
        &self.roots
    }

    pub(crate) fn refresh_roots(&mut self) {
        self.roots = Roots::of(&self.root, &self.config);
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
        self.ensure_owner()?;
        config.id.clone_from(&self.config.id);
        config.format = self.config.format;
        if config.schema.node_levels().is_empty() || config.schema.template.trim().is_empty() {
            return Err(Error::Conflict(
                "the schema needs at least one level that is not a tag group, and a template"
                    .into(),
            ));
        }
        config.schema.tag_levels.dedup();
        if let Some(stray) = config
            .schema
            .tag_levels
            .iter()
            .find(|t| !config.schema.levels.contains(t))
        {
            return Err(Error::Conflict(format!(
                "the tag group '{stray}' is not one of the folder levels"
            )));
        }
        for tag_level in &config.schema.tag_levels {
            if !crate::tags::is_facet(self.catalog.conn(), tag_level)? {
                return Err(Error::Conflict(format!(
                    "'{tag_level}' is not a tag group of this library"
                )));
            }
        }
        crate::schema::Template::parse(&config.schema.template)?;
        crate::schema::Template::parse(&config.schema.fallback)?;
        crate::scan::validate_config(&config.scan)?;
        validate_types(&mut config.types)?;
        validate_folders(&mut config.organize)?;
        let mut names = std::collections::HashSet::new();
        if let Some(bad) = config
            .folders
            .iter()
            .find(|f| !folders::valid_name(&f.name) || !names.insert(f.name.to_lowercase()))
        {
            return Err(Error::Conflict(format!(
                "'{}' cannot be the name of an additional folder",
                bad.name
            )));
        }

        let path = self.meta_dir().join(CONFIG_FILE);
        let _guard = config_write_lock();
        // Never replace a file we cannot read or parse: it may hold look-up
        // definitions and comments a half-finished hand edit broke (review C32).
        let current = fs::read_to_string(&path).map_err(|e| {
            Error::Conflict(format!(
                "library.toml cannot be read ({e}); the settings were not saved"
            ))
        })?;
        let text = merge_toml(&current, &config)?;
        // Never write what we could not read back.
        let parsed: LibraryConfig = toml::from_str(&text)?;
        debug_assert_eq!(parsed, config);
        write_atomic(&path, text.as_bytes())?;
        self.catalog.sync_node_types(&config.schema.node_levels())?;
        crate::tags::ensure_type_facet(self.catalog.conn(), !config.types.list.is_empty())?;
        self.config = config;
        self.refresh_roots();
        Ok(())
    }

    /// The kinds of item this library holds ([`TypesConfig::list`]).
    pub fn types(&self) -> &TypesConfig {
        &self.config.types
    }

    /// Scan the library folder and update the catalog (see [`crate::scan`]).
    /// Set `cancel` (typically shared as an `Arc<AtomicBool>`) to stop early.
    pub fn scan(&mut self, progress: &dyn ProgressSink, cancel: &AtomicBool) -> Result<ScanReport> {
        self.ensure_no_pending_organize()?;
        scan::scan(
            &mut self.catalog,
            &self.roots,
            &self.config.scan,
            progress,
            cancel,
            false,
            crate::video::Shelf::of_schema(&self.config.schema),
        )
    }

    /// Scan like [`Library::scan`], but mark vanished files missing even when most of
    /// the library vanished at once (after the user confirmed a
    /// [`ScanReport::suspicious_vanish`]).
    pub fn scan_confirm_missing(
        &mut self,
        progress: &dyn ProgressSink,
        cancel: &AtomicBool,
    ) -> Result<ScanReport> {
        self.ensure_no_pending_organize()?;
        scan::scan(
            &mut self.catalog,
            &self.roots,
            &self.config.scan,
            progress,
            cancel,
            true,
            crate::video::Shelf::of_schema(&self.config.schema),
        )
    }

    /// Why this library's location needs care, if it does: a sync folder (open it
    /// from one machine at a time; conflict copies possible) or a network share (no WAL; slower, less safe).
    pub fn location_warning(&self) -> Option<LocationWarning> {
        location_warning(&self.root)
    }

    /// Build a filing plan (see [`crate::plan`]).
    pub fn plan(&self, scope: &PlanScope) -> Result<Plan> {
        plan::plan_build(&self.catalog, &self.config, &self.roots, scope)
    }

    /// Apply a plan (see [`crate::filing`]). Set `cancel` to stop after the current
    /// move; the journal then stays pending and can be resumed.
    pub fn apply(
        &mut self,
        plan: &Plan,
        progress: &dyn FilingSink,
        cancel: &AtomicBool,
    ) -> Result<FilingReport> {
        self.ensure_owner()?;
        let result = filing::apply(self, plan, progress, cancel);
        self.refresh_organize_pending();
        result
    }

    /// Undo an applied plan by id.
    pub fn undo(
        &mut self,
        id: &str,
        progress: &dyn FilingSink,
        cancel: &AtomicBool,
    ) -> Result<FilingReport> {
        self.ensure_owner()?;
        let result = filing::undo(self, id, progress, cancel);
        self.refresh_organize_pending();
        result
    }

    /// [`Error::OrganizePending`] while an Organize run (apply or undo) is interrupted:
    /// scans and assignments would change what its journal relies on. The app offers
    /// [`Library::journal_resume`] or [`Library::journal_rollback`] first.
    /// A journal file that cannot be read or trusted blocks the same way, with
    /// [`Error::InvalidJournal`] naming the file (review O8).
    pub fn ensure_no_pending_organize(&self) -> Result<()> {
        self.ensure_owner()?;
        match &self.organize_pending {
            Some(blocker) => Err(blocker.clone().into_error()),
            None => Ok(()),
        }
    }

    fn refresh_organize_pending(&mut self) {
        self.organize_pending = journal_blocker(&self.meta_dir());
    }

    /// Take over the interrupted Organize run `id`, recorded on another computer or by
    /// an older version ([`Error::JournalForeign`]), after the user confirmed it:
    /// [`Library::journal_resume`] and [`Library::journal_rollback`] then accept it.
    pub fn journal_adopt(&mut self, id: &str) -> Result<()> {
        filing::adopt(self, id)
    }

    /// Copies of Organize journals under another file name in `.archivist/journal/`
    /// (a sync client's conflict copies): ignored, but worth telling the user (file
    /// names).
    pub fn stray_journals(&self) -> Result<Vec<String>> {
        Ok(journal::list(&self.meta_dir())?.strays)
    }

    /// The most recent plan that can be undone.
    pub fn last_undoable(&self) -> Result<Option<String>> {
        Ok(journal::load_all(&self.meta_dir())?
            .into_iter()
            .find(|j| j.state == JournalState::Complete)
            .map(|j| j.id))
    }

    /// Journals of interrupted applies or undos, newest first. Offer each for
    /// [`Library::journal_resume`] or [`Library::journal_rollback`]. Journal files that
    /// cannot be used are listed last as interrupted runs whose summary says why (their
    /// resume fails with [`Error::InvalidJournal`]): they may be one, so work waits.
    pub fn pending_journals(&self) -> Result<Vec<HistoryEntry>> {
        let listing = journal::list(&self.meta_dir())?;
        let mut out: Vec<HistoryEntry> = listing
            .journals
            .iter()
            .filter(|j| j.is_pending())
            .map(Journal::history_entry)
            .collect();
        out.extend(listing.unreadable.iter().map(|u| HistoryEntry {
            id: u.file.strip_suffix(".json").unwrap_or(&u.file).to_owned(),
            created: 0,
            finished: None,
            state: JournalState::Applying,
            mode: FilingMode::Move,
            moved: 0,
            failed: 0,
            items: 0,
            undone: false,
            summary: u.message(),
        }));
        Ok(out)
    }

    /// Finish an interrupted apply or undo.
    pub fn journal_resume(
        &mut self,
        id: &str,
        progress: &dyn FilingSink,
        cancel: &AtomicBool,
    ) -> Result<FilingReport> {
        self.ensure_owner()?;
        let result = filing::resume(self, id, progress, cancel);
        self.refresh_organize_pending();
        result
    }

    /// Reverse an interrupted apply or undo.
    pub fn journal_rollback(
        &mut self,
        id: &str,
        progress: &dyn FilingSink,
        cancel: &AtomicBool,
    ) -> Result<FilingReport> {
        self.ensure_owner()?;
        let result = filing::rollback(self, id, progress, cancel);
        self.refresh_organize_pending();
        result
    }

    /// Applied plans, newest first.
    pub fn history_list(&self) -> Result<Vec<HistoryEntry>> {
        journal::history_at(&self.root)
    }

    /// The thumbnail cache (see [`crate::thumbs`]), with this library's page renderer.
    /// The handle needs no library lock.
    pub fn thumbs(&self) -> Thumbs {
        Thumbs::new(&self.meta_dir()).with_renderer(self.renderer.clone())
    }

    /// Use this PDF helper from now on for covers, details (analysis) and look-up text
    /// excerpts (`None`, the default: PDFs get none of those). Not stored: the app and
    /// the CLI set it on every open.
    pub fn set_renderer(&mut self, renderer: Option<RenderConfig>) {
        self.renderer = renderer;
    }

    /// The PDF helper set with [`Library::set_renderer`].
    pub fn renderer(&self) -> Option<&RenderConfig> {
        self.renderer.as_ref()
    }

    /// Where to read each of `hashes` for a thumbnail: one present (not cloud-only)
    /// location per blob. Hashes with no present file are left out.
    pub fn thumb_sources(&self, hashes: &[ContentHash]) -> Result<Vec<ThumbSource>> {
        let mut stmt = self.catalog.conn().prepare_cached(
            "SELECT b.media_type, b.size, COALESCE(l.disk_path, l.path)
             FROM blobs b JOIN locations l ON l.hash = b.hash AND l.state = 'present'
             WHERE b.hash = ?1 ORDER BY l.path LIMIT 1",
        )?;
        let mut out = Vec::with_capacity(hashes.len());
        for hash in hashes {
            let row: Option<(String, i64, String)> = stmt
                .query_row([hash], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .optional()?;
            if let Some((media_type, size, rel)) = row {
                out.push(ThumbSource {
                    hash: *hash,
                    media_type,
                    size: u64::try_from(size).unwrap_or(0),
                    path: crate::filing::fsops::abs_path(&self.roots, &rel),
                });
            }
        }
        Ok(out)
    }

    /// The cover thumbnail of blob `hash` at `size`, rendered and cached on first use
    /// (see [`crate::thumbs`]). `None`: the file has no readable cover (remembered), or
    /// no present copy right now (not remembered). [`Error::HashNotFound`] for an
    /// unknown blob.
    pub fn thumbnail(&self, hash: &ContentHash, size: ThumbSize) -> Result<Option<PathBuf>> {
        let thumbs = self.thumbs();
        match thumbs.lookup(hash, size) {
            Cached::Hit(path) => return Ok(Some(path)),
            Cached::NoCover => return Ok(None),
            Cached::Unknown => {}
        }
        let known: bool = self
            .catalog
            .conn()
            .prepare_cached("SELECT 1 FROM blobs WHERE hash = ?1")?
            .exists([hash])?;
        if !known {
            return Err(Error::HashNotFound(hash.to_string()));
        }
        match self.thumb_sources(std::slice::from_ref(hash))?.first() {
            Some(source) => thumbs.get_or_generate(source, size),
            None => Ok(None),
        }
    }

    /// What the thumbnail cache holds for the item `uid`'s cover (its own, an online
    /// one) and which one it shows. `None`: the item has no present file.
    pub fn cover_status(&self, uid: &str) -> Result<Option<crate::thumbs::CoverStatus>> {
        let choice = self.catalog.item_cover_choice(uid)?;
        Ok(self
            .catalog
            .item_cover_hash(uid)?
            .map(|hash| self.thumbs().status(&hash, choice)))
    }

    /// Choose which cover the item `uid` shows ([`crate::thumbs::CoverChoice`]); kept
    /// in the catalog. Returns the new [`Library::cover_status`].
    pub fn set_cover_choice(
        &mut self,
        uid: &str,
        choice: crate::thumbs::CoverChoice,
    ) -> Result<Option<crate::thumbs::CoverStatus>> {
        self.catalog.item_set_cover_choice(uid, choice)?;
        self.cover_status(uid)
    }

    /// Render the thumbnails of `hashes` that are not cached yet (see
    /// [`Thumbs::generate_all`]). For work off the library lock, take
    /// [`Library::thumb_sources`] and [`Library::thumbs`] and call `generate_all` on
    /// another thread instead.
    pub fn thumbnails_generate(
        &self,
        hashes: &[ContentHash],
        progress: &dyn ThumbSink,
        cancel: &AtomicBool,
    ) -> Result<ThumbReport> {
        let sources = self.thumb_sources(hashes)?;
        let unavailable = hashes.len() - sources.len();
        let mut report = self.thumbs().generate_all(&sources, progress, cancel);
        report.unavailable = unavailable;
        Ok(report)
    }

    /// Known vocabulary of this library's type (empty for types without a preset).
    pub fn seed(&self) -> BTreeMap<String, Vec<crate::preset::SeedNode>> {
        let mut seed = Preset::get(&self.config.kind)
            .map(|preset| preset.seed)
            .unwrap_or_default();
        crate::tags::seed_types(&mut seed, &self.config.types.list);
        seed
    }

    /// Analyze the library (see [`crate::analyze`]): extract signals, group files into
    /// items, propose ontology nodes, write a suggestion for every undecided item and
    /// accept the sure ones ([`OrganizeConfig::automatic`]). Set `cancel` to stop early; a
    /// cancelled run writes no suggestions.
    pub fn analyze(
        &mut self,
        progress: &dyn AnalysisSink,
        cancel: &AtomicBool,
    ) -> Result<AnalyzeReport> {
        self.ensure_owner()?;
        let seed = self.seed();
        let mut report = analyze::analyze(
            &mut self.catalog,
            &self.roots,
            &self.config.schema,
            &seed,
            self.renderer.as_ref(),
            &self.config.organize,
            progress,
            cancel,
        )?;
        if !report.cancelled {
            report.tags = self.catalog.tags_sync(&seed)?;
        }
        Ok(report)
    }

    /// Bring every item's tags in line with what its files and look-ups say (see
    /// [`crate::tags`]): the user's own tags and removals are kept. Analysis does this
    /// itself.
    pub fn tags_refresh(&mut self) -> Result<crate::tags::TagSyncReport> {
        self.ensure_owner()?;
        let seed = self.seed();
        self.catalog.tags_sync(&seed)
    }

    /// Add a tag to item `uid` as the user (see [`Catalog::item_tag_add`]).
    pub fn item_tag_add(&mut self, uid: &str, facet: &str, name: &str) -> Result<crate::ItemTag> {
        self.ensure_owner()?;
        let seed = self.seed();
        self.catalog.item_tag_add(uid, facet, name, &seed)
    }

    /// Tag groups of this library (see [`Catalog::facets`]).
    pub fn facets(&self) -> Result<Vec<crate::FacetInfo>> {
        self.catalog.facets(&self.config.schema.tag_levels)
    }

    /// Remove tag group `id` and its tags (see [`Catalog::facet_remove`]).
    pub fn facet_remove(&mut self, id: &str) -> Result<usize> {
        self.ensure_owner()?;
        let tag_levels = self.config.schema.tag_levels.clone();
        self.catalog.facet_remove(id, &tag_levels)
    }

    /// Suggest again for the undecided items from the stored signals (no file is read;
    /// see [`analyze::refresh`]). [`Library::item_assign_path`] does this itself; call
    /// it after accepting suggestions or placing items through the [`Catalog`], so items
    /// like the one just placed follow it.
    pub fn refresh_suggestions(&mut self) -> Result<AnalyzeReport> {
        self.refresh_suggestions_until(&AtomicBool::new(false))
    }

    /// [`Library::refresh_suggestions`], writing nothing when `cancel` is set before it is
    /// finished (`AnalyzeReport::cancelled`).
    pub fn refresh_suggestions_until(&mut self, cancel: &AtomicBool) -> Result<AnalyzeReport> {
        self.ensure_owner()?;
        let seed = self.seed();
        analyze::refresh(
            &mut self.catalog,
            &self.config.schema,
            &seed,
            &self.config.organize,
            cancel,
        )
    }

    /// Forget the missing files of items `uids` (of every item with one when `None`) and
    /// delete the items left without a file (see [`Catalog::forget_missing`]). Files on
    /// disk are never touched. Refused while an interrupted Organize waits.
    pub fn forget_missing(&mut self, uids: Option<&[&str]>) -> Result<crate::ForgetReport> {
        self.ensure_no_pending_organize()?;
        self.catalog.forget_missing(uids)
    }

    /// Take back a placement that was not organized yet and suggest a place for the
    /// item again (see [`Catalog::item_unplace`]).
    pub fn item_unplace(&mut self, uid: &str) -> Result<()> {
        self.items_unplace(&[uid])
    }

    /// [`Library::item_unplace`] for many items, suggesting again once.
    pub fn items_unplace(&mut self, uids: &[&str]) -> Result<()> {
        self.ensure_no_pending_organize()?;
        for uid in uids {
            self.catalog.item_unplace(uid)?;
        }
        self.refresh_suggestions()?;
        Ok(())
    }

    /// Ask the enabled tag providers that *this machine* approved (design §7, review D1)
    /// about the items in `scope`, in `[providers] enabled` order, using this user's
    /// approval store and the OS keychain. Answers are cached and stored as
    /// `provider:<id>` signals; analysis then runs again so they reach the
    /// suggestions (never a direct assignment). Failures are counted in the report.
    pub fn providers_run(
        &mut self,
        scope: &ProviderScope,
        progress: &dyn ProviderSink,
        cancel: &AtomicBool,
    ) -> Result<ProviderReport> {
        let env = ProviderEnv::system()?;
        self.providers_run_with(&env, scope, progress, cancel)
    }

    /// [`Library::providers_run`] with the given approval store and key store.
    pub fn providers_run_with(
        &mut self,
        env: &ProviderEnv,
        scope: &ProviderScope,
        progress: &dyn ProviderSink,
        cancel: &AtomicBool,
    ) -> Result<ProviderReport> {
        self.providers_run_options(env, scope, &Default::default(), progress, cancel)
    }

    /// [`Library::providers_run_with`] with options (`refresh`: ask again instead of
    /// using saved answers).
    pub fn providers_run_options(
        &mut self,
        env: &ProviderEnv,
        scope: &ProviderScope,
        options: &crate::providers::ProviderOptions,
        progress: &dyn ProviderSink,
        cancel: &AtomicBool,
    ) -> Result<ProviderReport> {
        self.ensure_owner()?;
        crate::providers::run_providers(self, env, scope, options, progress, cancel)
    }

    /// Assign an item by a path of names, outermost first
    /// (`["D&D", "5e", "Adventures", "Curse of Strahd"]`). Missing nodes are created
    /// (confirmed); in product libraries a name past the last node level is the product
    /// title. This is a user correction for this item only (see
    /// [`Catalog::item_assign`]). Returns the place (one value per named level).
    pub fn item_assign_path(
        &mut self,
        uid: &str,
        names: &[&str],
        fields: Map<String, Value>,
    ) -> Result<Vec<i64>> {
        self.item_assign_path_with(uid, names, fields, &AssignOptions::default())
    }

    /// [`Library::item_assign_path`] with options, e.g. extracted values to teach as
    /// aliases of the chosen nodes (see [`Catalog::item_assign_with`]).
    pub fn item_assign_path_with(
        &mut self,
        uid: &str,
        names: &[&str],
        fields: Map<String, Value>,
        options: &AssignOptions,
    ) -> Result<Vec<i64>> {
        let place = self.item_place(uid, names, fields, options)?;
        self.refresh_suggestions()?;
        Ok(place)
    }

    /// [`Library::item_assign_path_with`] without suggesting again: the caller sees to
    /// [`Library::refresh_suggestions`].
    pub fn item_place(
        &mut self,
        uid: &str,
        names: &[&str],
        mut fields: Map<String, Value>,
        options: &AssignOptions,
    ) -> Result<Vec<i64>> {
        self.ensure_no_pending_organize()?;
        if self.catalog.item_get(uid)?.is_none() {
            return Err(Error::ItemNotFound(uid.to_owned()));
        }
        let seed = self.seed();
        // New places and the assignment in one transaction: a refused assignment (a
        // `teach` value that does not fit) leaves no places behind (review C33).
        let tx = self.catalog.conn_mut().transaction()?;
        let (place, product) = analyze::resolve_user_path(&tx, &self.config.schema, &seed, names)?;
        if let Some(product) = product {
            fields.insert("product".into(), Value::from(product.clone()));
            fields.insert("title".into(), Value::from(product));
        }
        crate::review::assign_with(&tx, uid, &place, &fields, options)?;
        tx.commit()?;
        Ok(place)
    }
}

/// Write `bytes` to `path` via a synced temp file and a rename, so a crash never leaves
/// a half-written file.
/// Serializes read-modify-write of `library.toml` within this process
/// ([`Library::save_config`] and the `[providers]` writer).
pub(crate) fn config_write_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// What blocks work in the library at `meta` (an interrupted run, an unusable journal
/// file, or a journal folder that cannot be read at all).
pub(crate) fn journal_blocker(meta: &Path) -> Option<journal::Blocker> {
    match journal::list(meta) {
        Ok(listing) => journal::blocker(&listing, None),
        Err(e) => Some(journal::Blocker::Unreadable(format!(
            "the Organize records in .archivist/journal can't be read ({e})"
        ))),
    }
}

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
/// Longest type name.
const MAX_TYPE_CHARS: usize = 40;

/// Folder schemes name folders inside the library, each once (written the way the
/// library writes paths: `/` separators, no leading or trailing one).
fn validate_folders(organize: &mut OrganizeConfig) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for folder in &mut organize.folders {
        let clean = folder
            .path
            .replace('\\', "/")
            .split('/')
            .filter(|c| !c.is_empty() && *c != ".")
            .collect::<Vec<_>>()
            .join("/");
        if clean.is_empty()
            || clean.split('/').any(|c| c == "..")
            || folders::inner(&clean).contains(':')
        {
            return Err(Error::Conflict(format!(
                "'{}' isn't a folder inside the library",
                folder.path
            )));
        }
        if !seen.insert(folder_key(&clean)) {
            return Err(Error::Conflict(format!(
                "the folder '{clean}' has two schemes"
            )));
        }
        folder.path = clean;
    }
    Ok(())
}

/// Types must have names, once each (case does not count); hidden ones must be types.
fn validate_types(types: &mut TypesConfig) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for name in &mut types.list {
        *name = name.trim().to_owned();
        if name.is_empty() || name.chars().count() > MAX_TYPE_CHARS {
            return Err(Error::Conflict(format!(
                "a type needs a name of at most {MAX_TYPE_CHARS} characters"
            )));
        }
        if !seen.insert(name.to_lowercase()) {
            return Err(Error::Conflict(format!("the type '{name}' appears twice")));
        }
    }
    types
        .hidden
        .retain(|h| types.list.iter().any(|t| t.eq_ignore_ascii_case(h.trim())));
    Ok(())
}

fn merge_toml(current: &str, config: &LibraryConfig) -> Result<String> {
    use toml_edit::{DocumentMut, Item};
    let fresh: DocumentMut = toml::to_string_pretty(config)
        .expect("config serializes")
        .parse()
        .expect("serialized config parses");
    let mut doc = current.parse::<DocumentMut>().map_err(|e| {
        Error::Conflict(format!(
            "library.toml is not valid TOML; fix it first, the settings were not saved ({})",
            e.to_string().trim()
        ))
    })?;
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
                // Keys the config models but no longer has (the last `[[organize.folder]]`).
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
    // The last additional folder was taken out.
    if !fresh.contains_key("folders") {
        doc.remove("folders");
    }
    Ok(doc.to_string())
}

/// Whether `table.key` is a field of [`LibraryConfig`] (as opposed to a key we do not
/// know and must keep).
fn is_modelled(table: &str, key: &str) -> bool {
    matches!(
        (table, key),
        (
            "schema",
            "levels" | "tag_levels" | "item" | "template" | "fallback"
        ) | ("scan", "extensions" | "ignore" | "watch")
            | ("organize", "enabled" | "automatic" | "folder")
            | ("filing", "mode" | "inbox")
            | ("backups", "keep")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_deepest_folder_scheme_decides() {
        let keep = |path: &str| FolderScheme {
            path: path.into(),
            scheme: FolderSchemeKind::Keep,
        };
        let organize = OrganizeConfig {
            automatic: true,
            folders: vec![keep("Maps"), keep("D&D/5e/Maps")],
        };
        assert!(organize.keeps("Maps/Forest/clearing.jpg"));
        assert!(organize.keeps("maps/harbor.png"), "case is ignored");
        assert!(organize.keeps("Maps"));
        assert!(organize.keeps("D&D/5e/Maps/castle.jpg"));
        assert!(!organize.keeps("Mapsx/a.jpg"), "whole folder names only");
        assert!(!organize.keeps("D&D/5e/Adventures/Maps/castle.jpg"));
        assert!(!organize.keeps("Tokens/goblin.png"));
        assert_eq!(OrganizeConfig::default().folder_scheme("Maps/a.jpg"), None);
    }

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
        // The comics preset lists its look-ups; a hand edit of that list is kept.
        assert!(
            text.contains("enabled = [\"metron\", \"comicvine\"]"),
            "{text}"
        );
        let text = text
            .replace("[schema]", "# my schema notes\n[schema]")
            .replace(
                "enabled = [\"metron\", \"comicvine\"]",
                "enabled = [\"metron\"]",
            );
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
    fn sync_folders_are_detected() {
        assert!(is_sync_folder(Path::new("/Users/me/Dropbox/Comics")));
        assert!(is_sync_folder(Path::new(
            "C:/Users/me/OneDrive - Acme/Books"
        )));
        assert!(is_sync_folder(Path::new(
            "/Users/me/Library/Mobile Documents/com~apple~CloudDocs/RPG"
        )));
        assert!(!is_sync_folder(Path::new("/Users/me/Documents/Comics")));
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
