//! "Attempting" markers: a small file written before a risky parse (PDF metadata, a
//! cover) and removed when it ends. If the process dies mid-parse (a stack overflow
//! aborts it; `catch_unwind` cannot help) the marker stays, and the next attempt with
//! the same version skips the file instead of crashing again. The marker holds the
//! version of the operation (`CONTENT_VERSION`, `THUMB_VERSION`), so bumping it retries.
//!
//! Several threads of this process may work on the same file at once; a marker held
//! by a live attempt in this process is not taken as evidence of a crash.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};

/// Markers held by attempts running in this process, with their counts.
static IN_FLIGHT: LazyLock<Mutex<HashMap<PathBuf, usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Outcome of [`begin`].
#[derive(Debug)]
pub(crate) enum Begin {
    /// Go ahead; the marker is removed when the guard drops.
    Go(Attempt),
    /// An earlier attempt at this version never finished: skip the file. Record the
    /// outcome, then call [`clear`].
    Crashed,
}

/// A running attempt (see [`begin`]).
#[derive(Debug)]
pub(crate) struct Attempt {
    marker: PathBuf,
}

fn lock() -> std::sync::MutexGuard<'static, HashMap<PathBuf, usize>> {
    IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner())
}

/// The version recorded in `marker`, if any.
fn recorded(marker: &Path) -> Option<i64> {
    fs::read_to_string(marker).ok()?.trim().parse().ok()
}

/// Start an attempt guarded by `marker` at `version`.
pub(crate) fn begin(marker: &Path, version: i64) -> Begin {
    let mut map = lock();
    let live = map.get(marker).copied().unwrap_or(0);
    if live == 0 {
        if recorded(marker).is_some_and(|v| v >= version) {
            tracing::warn!(marker = %marker.display(), "an earlier attempt did not finish; skipping the file");
            return Begin::Crashed;
        }
        let written = marker
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(marker, version.to_string()));
        if let Err(e) = written {
            tracing::debug!(marker = %marker.display(), error = %e, "attempt marker not written");
        }
    }
    *map.entry(marker.to_owned()).or_insert(0) += 1;
    Begin::Go(Attempt {
        marker: marker.to_owned(),
    })
}

/// Remove a crash marker once its outcome is recorded.
pub(crate) fn clear(marker: &Path) {
    let map = lock();
    if !map.contains_key(marker) {
        let _ = fs::remove_file(marker);
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        let mut map = lock();
        let last = match map.get_mut(&self.marker) {
            Some(count) => {
                *count -= 1;
                *count == 0
            }
            None => true,
        };
        if last {
            map.remove(&self.marker);
            let _ = fs::remove_file(&self.marker);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_left_behind_skips_until_the_version_changes() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("sub/abc.extract");
        // A clean attempt leaves nothing behind.
        let Begin::Go(attempt) = begin(&marker, 1) else {
            panic!("fresh attempt skipped")
        };
        assert_eq!(recorded(&marker), Some(1));
        drop(attempt);
        assert!(!marker.exists());

        // A process that died mid-parse leaves the marker: the next run skips.
        fs::write(&marker, "1").unwrap();
        assert!(matches!(begin(&marker, 1), Begin::Crashed));
        assert!(matches!(begin(&marker, 1), Begin::Crashed));
        // A newer version retries (and overwrites the marker while it runs).
        let Begin::Go(attempt) = begin(&marker, 2) else {
            panic!("new version skipped")
        };
        assert_eq!(recorded(&marker), Some(2));
        drop(attempt);
        assert!(!marker.exists());

        fs::write(&marker, "1").unwrap();
        clear(&marker);
        assert!(!marker.exists());
    }

    #[test]
    fn concurrent_attempts_in_this_process_are_not_crashes() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("x.attempt");
        let Begin::Go(first) = begin(&marker, 1) else {
            panic!()
        };
        let Begin::Go(second) = begin(&marker, 1) else {
            panic!("a live attempt was taken for a crash")
        };
        drop(first);
        assert!(marker.exists(), "still held by the second attempt");
        clear(&marker); // held: not removed
        assert!(marker.exists());
        drop(second);
        assert!(!marker.exists());
    }
}
