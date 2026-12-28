//! Domain logic for Archivist.
//!
//! This crate is UI-agnostic: the desktop app and the CLI are thin layers over it.
//! See `docs/design.md` for the overall design and milestones.

/// SQL (a string literal, for `concat!`) selecting the ids of items whose every path is
/// excluded by the scan rules (`locations.state = 'excluded'`, and at least one such
/// path): hidden from lists and counts until the rule is removed (review C29).
macro_rules! excluded_items_sql {
    () => {
        "SELECT x.item_id FROM (
           SELECT b.item_id FROM locations l JOIN blobs b ON b.hash = l.hash
           WHERE l.state = 'excluded' AND b.item_id IS NOT NULL
           UNION SELECT item_id FROM locations
           WHERE state = 'excluded' AND item_id IS NOT NULL) x
         WHERE NOT EXISTS (SELECT 1 FROM blobs b JOIN locations l ON l.hash = b.hash
                           WHERE b.item_id = x.item_id AND l.state != 'excluded')
           AND NOT EXISTS (SELECT 1 FROM locations l
                           WHERE l.item_id = x.item_id AND l.state != 'excluded')"
    };
}
pub(crate) use excluded_items_sql;

pub mod analyze;
pub mod assistant;
pub mod attach;
pub(crate) mod attempt;
pub mod backup;
pub mod bulk;
pub mod catalog;
pub mod cloud;
pub mod delete;
pub mod extract;
pub mod filing;
pub mod folders;
pub mod forget;
pub mod format;
pub mod hash;
pub mod home;
pub mod index;
pub mod interrupt;
pub mod journal;
pub mod leftovers;
pub mod library;
pub mod lock;
pub mod mcp;
pub mod ontology;
pub mod plan;
pub mod preset;
pub mod priority;
pub mod providers;
pub mod read_only;
pub mod reader;
pub mod recent;
pub mod review;
pub mod scan;
pub mod schema;
pub mod stamp;
pub mod tags;
pub mod thumbs;
pub mod trash;
pub mod video;

pub use analyze::{
    AnalysisPhase, AnalysisProgress, AnalysisSink, AnalyzeReport, Reason, HIGH_CONFIDENCE,
};
pub use attach::Attachment;
pub use backup::BackupInfo;
pub use bulk::{BulkTagReport, FolderInfo, FolderTag, SelectionTag, SubfolderTag, TagRule};
pub use catalog::{
    Catalog, ContentFilter, ContentState, ItemCursor, ItemFilter, ItemList, ItemSort, SortKey,
};
pub use delete::DeleteReport;
pub use extract::unpack;
pub use filing::{FilingProgress, FilingReport, FilingSink};
pub use folders::{FolderConfig, LibraryFolder, Roots};
pub use forget::ForgetReport;
pub use hash::ContentHash;
pub use journal::{history_at, iso_utc, HistoryEntry, Journal, JournalState};
pub use library::{
    BackupConfig, FilingConfig, FilingMode, FolderScheme, FolderSchemeKind, Library, LibraryConfig,
    LibraryWarning, LocationWarning, OpenOptions, OrganizeConfig, ScanConfig, Schema, META_DIR,
};
pub use ontology::{NodeInfo, PathNode, TreeNode};
pub use plan::{Collision, Move, Plan, PlanScope};
pub use preset::{Preset, SeedNode};
pub use providers::{
    ProviderEnv, ProviderInfo, ProviderOptions, ProviderPhase, ProviderProgress, ProviderReport,
    ProviderScope, ProviderSink, TagProvider, TagRequest, TagResponse,
};
pub use read_only::ReadOnlyLibrary;
pub use recent::{RecentLibrary, RecentList};
pub use review::{
    teach_candidates, AssignOptions, Suggestion, SuggestionCursor, SuggestionFilter,
    SuggestionPage, TeachCandidate,
};
pub use scan::{NoProgress, ProgressSink, ScanPhase, ScanProgress, ScanReport};
pub use stamp::StampHandle;
pub use tags::{FacetInfo, ItemTag, TagSyncReport, TagValue};
pub use thumbs::{
    CoverChoice, CoverKind, CoverStatus, RenderConfig, ThumbReport, ThumbSink, ThumbSize,
    ThumbSource, Thumbs,
};

/// Version of the core library, shown in the app's About box and `archivist --version`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Errors returned by `archivist-core`.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0} is already an Archivist library")]
    AlreadyLibrary(std::path::PathBuf),
    #[error("{0} is not an Archivist library (no .archivist/library.toml)")]
    NotLibrary(std::path::PathBuf),
    #[error("{0} is not a directory")]
    NotDirectory(std::path::PathBuf),
    #[error("unknown library type '{0}'")]
    UnknownPreset(String),
    #[error("unsupported library format {found} (this version supports up to {supported})")]
    UnsupportedFormat { found: u32, supported: u32 },
    #[error("invalid library.toml: {0}")]
    InvalidConfig(#[from] toml::de::Error),
    #[error("library is already open elsewhere (lock held on {0})")]
    Locked(std::path::PathBuf),
    /// Another machine has the library open (its stamp is fresh; see [`stamp`]).
    /// Open with [`OpenOptions::force`] only if that machine is off or crashed, or the
    /// sync is behind.
    #[error(
        "this library is open on {host} (last active {}); close it there first, or open it anyway if {host} is off or crashed",
        describe_time(*since)
    )]
    OpenElsewhere {
        host: String,
        /// Unix seconds of that machine's last heartbeat.
        since: i64,
    },
    /// The catalog failed its integrity check or is not a database. Offer
    /// [`backup::restore`] with the latest snapshot ([`backup::list`]).
    #[error("the catalog {} is damaged ({detail}); restore a snapshot (`archivist restore --latest`)", path.display())]
    CatalogDamaged {
        path: std::path::PathBuf,
        detail: String,
    },
    /// The catalog belongs to another library (its `library_id` differs from
    /// `library.toml`), e.g. it was copied in from elsewhere.
    #[error("the catalog {} belongs to another library; restore a snapshot of this library (`archivist restore --latest`), or move the file away and start a new catalog (`--new-catalog`)", path.display())]
    WrongCatalog { path: std::path::PathBuf },
    /// `library.toml` is there but the catalog is not (deleted, or a sync client has
    /// not delivered it yet). Never silently replaced by an empty one (review C24):
    /// offer [`backup::restore`] with the latest snapshot, or
    /// [`Library::open_new_catalog`] to start over on purpose.
    #[error("the catalog {} is missing (a sync may still be in progress); restore a snapshot (`archivist restore --latest`) or start a new, empty catalog (`--new-catalog`)", path.display())]
    CatalogMissing { path: std::path::PathBuf },
    /// Another computer took this library over while it was open here (its stamp
    /// replaced ours, see [`stamp`]). Nothing more is written; close the library.
    #[error(
        "{host} has taken this library over; close it here (changes from now on would conflict)"
    )]
    TakenOver { host: String },
    #[error("no catalog snapshot {0}")]
    BackupNotFound(String),
    #[error(
        "unsupported catalog schema version {found} (this version supports up to {supported})"
    )]
    UnsupportedCatalog { found: usize, supported: usize },
    /// A read-only open ([`ReadOnlyLibrary`]) found a catalog at an older schema
    /// version: only a writing open migrates it.
    #[error(
        "the catalog is from an older version of Archivist (schema {found}, this version uses {supported}); open this library in the app, or with a writing command, first"
    )]
    CatalogNeedsUpgrade { found: usize, supported: usize },
    /// A read-only open ([`ReadOnlyLibrary`]) found an interrupted catalog restore
    /// ([`backup::RESTORE_MARKER`]): only a writing open finishes or undoes it.
    #[error(
        "a catalog restore was interrupted; finish the restore by opening the library in the app (or with a writing command)"
    )]
    RestorePending,
    /// Another process holds this library's search index lock (the app's indexing, or
    /// `archivist index`): only one writes the index at a time (`docs/indexing.md` §5.5).
    #[error("this library's search index is being updated elsewhere (the app, or another `archivist index`); try again later")]
    IndexBusy(std::path::PathBuf),
    /// This library has no search index on this computer yet.
    #[error("this library has no search index on this computer yet; turn indexing on (`archivist index --on`)")]
    NoIndex,
    #[error("invalid ignore pattern {0}")]
    InvalidGlob(String),
    #[error("'{0}' is not a valid hash or hash prefix")]
    InvalidHash(String),
    #[error("no content with hash {0}")]
    HashNotFound(String),
    #[error("hash prefix {0} is ambiguous")]
    AmbiguousHash(String),
    #[error("no item {0}")]
    ItemNotFound(String),
    #[error("no ontology node {0}")]
    NodeNotFound(i64),
    #[error("invalid ontology change: {0}")]
    InvalidOntology(String),
    #[error("{0}")]
    Conflict(String),
    #[error("invalid template {0}")]
    InvalidTemplate(String),
    /// An Organize run (apply or undo) was interrupted: resume or roll it back first
    /// ([`Library::journal_resume`], [`Library::journal_rollback`]). Scans, assignments,
    /// new plans and undos wait until then.
    #[error("an Organize run (plan {id}) was interrupted; resume it or roll it back first")]
    OrganizePending { id: String },
    /// Deleting the library was refused: an Organize run (apply or undo) was
    /// interrupted, or a journal file cannot be read. Deleting `.archivist/` would lose
    /// the record of half-moved files ([`Library::delete`]).
    #[error("an Organize run was interrupted ({detail}); finish or undo the interrupted Organize first, so the record of half-moved files is not lost")]
    DeleteOrganizePending { detail: String },
    /// Deleting the library was refused: another computer has it open (its stamp is in
    /// `.archivist/open-on.json` with a recent heartbeat) ([`Library::delete`]).
    #[error(
        "this library is open on {host} (last active {}); close it there before deleting the library",
        describe_time(*since)
    )]
    DeleteOpenElsewhere { host: String, since: i64 },
    /// `.archivist/` could not be moved aside, so the folder is still a library (a
    /// program holds a file in it). Nothing of the library was deleted except its search
    /// index on this computer ([`Library::delete`]).
    #[error("{} could not be removed ({detail}); close any program using it (a sync client, an open window) and try again", path.display())]
    DeleteFailed {
        path: std::path::PathBuf,
        detail: String,
    },
    #[error("no filing journal {0}")]
    JournalNotFound(String),
    #[error("invalid journal {0}")]
    InvalidJournal(String),
    /// The interrupted Organize run `id` was recorded on another computer (`host`, if
    /// known) or by an older version: ask the user, then
    /// [`Library::journal_adopt`] it before resuming or rolling it back.
    #[error("plan {id} was interrupted on {}; confirm before finishing it here", host.as_deref().unwrap_or("another computer or an older version of Archivist"))]
    JournalForeign { id: String, host: Option<String> },
    /// A tag provider failed, or its configuration, approval or key is unusable.
    #[error("{0}")]
    Provider(String),
    #[error("catalog error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// "3 minutes ago", "at 2026-11-21 15:30 UTC".
fn describe_time(unix: i64) -> String {
    let ago = journal::unix_now() - unix;
    match ago {
        i64::MIN..=59 => "just now".into(),
        60..=3599 => format!("{} minutes ago", ago / 60),
        _ => {
            let (date, time) = journal::utc_parts(unix);
            format!(
                "on {}-{}-{} at {}:{} UTC",
                &date[..4],
                &date[4..6],
                &date[6..],
                &time[..2],
                &time[2..4]
            )
        }
    }
}
