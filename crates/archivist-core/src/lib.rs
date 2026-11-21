//! Domain logic for Archivist.
//!
//! This crate is UI-agnostic: the desktop app and the CLI are thin layers over it.
//! See `docs/design.md` for the overall design and milestones.

pub mod library;
pub mod preset;

pub use library::{Library, LibraryConfig, Schema};
pub use preset::Preset;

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
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
