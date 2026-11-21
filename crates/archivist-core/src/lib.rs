//! Domain logic for Archivist.
//!
//! This crate is UI-agnostic: the desktop app and the CLI are thin layers over it.
//! See `docs/design.md` for the overall design and milestones.

pub mod analyze;
pub mod catalog;
pub mod extract;
pub mod filing;
pub mod hash;
pub mod journal;
pub mod library;
pub mod lock;
pub mod ontology;
pub mod plan;
pub mod preset;
pub mod review;
pub mod scan;
pub mod schema;
pub mod sidecar;

pub use analyze::{
    AnalysisPhase, AnalysisProgress, AnalysisSink, AnalyzeReport, Reason, HIGH_CONFIDENCE,
};
pub use catalog::{Catalog, ItemCursor, ItemFilter, ItemList, ItemSort, SortKey};
pub use filing::{FilingProgress, FilingReport, FilingSink};
pub use hash::ContentHash;
pub use journal::{HistoryEntry, Journal, JournalState};
pub use library::{
    FilingConfig, FilingMode, Library, LibraryConfig, ScanConfig, Schema, SidecarMode, META_DIR,
};
pub use ontology::{NodeInfo, PathNode, TreeNode};
pub use plan::{Collision, Move, Plan, PlanScope};
pub use preset::{Preset, SeedNode};
pub use review::{Suggestion, SuggestionCursor, SuggestionFilter, SuggestionPage};
pub use scan::{NoProgress, ProgressSink, ScanPhase, ScanProgress, ScanReport};
pub use sidecar::SidecarReport;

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
    #[error(
        "unsupported catalog schema version {found} (this version supports up to {supported})"
    )]
    UnsupportedCatalog { found: usize, supported: usize },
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
    #[error("no filing journal {0}")]
    JournalNotFound(String),
    #[error("invalid journal {0}")]
    InvalidJournal(String),
    #[error("catalog error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
