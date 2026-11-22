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
        match try_lock_file(&path)? {
            Some(file) => Ok(LibraryLock { _file: file, path }),
            None => Err(Error::Locked(path)),
        }
    }

    /// Path of the lock file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Open (creating) `path` and take an exclusive OS lock on it: `Ok(None)` when another
/// process (or another handle in this process) holds it. Shared by the library lock and
/// the search index's `write.lock` (`index::store`).
pub(crate) fn try_lock_file(path: &Path) -> Result<Option<File>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    // A lock released a moment ago can linger briefly: on Unix a child process that
    // another thread is starting holds a copy of every descriptor until it execs. So
    // a library closed and reopened straight away must not look "open elsewhere":
    // retry for a short while before giving up.
    const ATTEMPTS: u32 = 20;
    const PAUSE: std::time::Duration = std::time::Duration::from_millis(25);
    for attempt in 1..=ATTEMPTS {
        // Fully qualified: std has an inherent `File::try_lock` since Rust 1.89,
        // newer than our MSRV.
        match fs4::FileExt::try_lock(&file) {
            Ok(()) => return Ok(Some(file)),
            Err(fs4::TryLockError::WouldBlock) if attempt < ATTEMPTS => std::thread::sleep(PAUSE),
            Err(fs4::TryLockError::WouldBlock) => return Ok(None),
            Err(fs4::TryLockError::Error(e)) => return Err(Error::Io(e)),
        }
    }
    unreachable!("the last attempt always returns")
}
