//! Exclusive lock on `.archivist/lock`, held for as long as a [`crate::Library`] is open
//! so two writers never work on the same catalog (design §3).

use crate::{Error, Result};
use std::{
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
};

/// Name of the lock file inside the library's meta directory.
pub const LOCK_FILE: &str = "lock";

/// An acquired library lock. Released when dropped (the OS also releases it if the
/// process dies, so a crash never leaves a library permanently locked).
#[derive(Debug)]
pub struct LibraryLock {
    _file: File,
    path: PathBuf,
}

impl LibraryLock {
    /// Try to take the exclusive lock in `meta_dir`; fails with [`Error::Locked`] if
    /// another process (or another open `Library` in this process) holds it.
    pub fn acquire(meta_dir: &Path) -> Result<LibraryLock> {
        let path = meta_dir.join(LOCK_FILE);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        // Fully qualified: std has an inherent `File::try_lock` since Rust 1.89, newer
        // than our MSRV.
        match fs4::FileExt::try_lock(&file) {
            Ok(()) => Ok(LibraryLock { _file: file, path }),
            Err(fs4::TryLockError::WouldBlock) => Err(Error::Locked(path)),
            Err(fs4::TryLockError::Error(e)) => Err(Error::Io(e)),
        }
    }

    /// Path of the lock file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}
