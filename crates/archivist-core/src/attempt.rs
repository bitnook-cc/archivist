//! "Attempting" markers: a small file written before a risky parse (PDF metadata, a
//! cover) and removed when it ends. If the process dies mid-parse (a stack overflow
//! aborts it; `catch_unwind` cannot help) the marker stays. The marker holds the
//! version of the operation (`CONTENT_VERSION`, `THUMB_VERSION`), so bumping it retries.
//!
//! When the process dies for any reason (a crash, a kill, the computer switched off),
//! every worker's current file has a marker, and most of them are innocent (review
//! C28). So a leftover marker is first only a *suspect*: the next attempt at that file
//! runs alone, with no other guarded attempt in flight, and its marker says so
//! (`<version> solo`). Only a file whose solo attempt died too is skipped from then on
//! ([`Begin::Crashed`]). Waiting to run alone is bounded ([`SOLO_WAIT`]): when the
//! other attempts do not drain in time the suspect runs alongside them again and stays
//! a suspect.
//!
//! Several threads of this process may work on the same file at once; a marker held
//! by a live attempt in this process is not taken as evidence of a crash.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Condvar, LazyLock, Mutex},
    time::{Duration, Instant},
};

/// Markers held by attempts running in this process, with their counts.
static IN_FLIGHT: LazyLock<Mutex<HashMap<PathBuf, usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Guarded attempts running in this process, and whether one runs alone.
#[derive(Debug, Default)]
struct Running {
    shared: usize,
    solo: bool,
}

static RUNNING: Mutex<Running> = Mutex::new(Running {
    shared: 0,
    solo: false,
});
static CHANGED: Condvar = Condvar::new();

/// Longest wait to run a suspect alone, or for a solo attempt to end.
const SOLO_WAIT: Duration = Duration::from_secs(60);

/// Outcome of [`begin`].
#[derive(Debug)]
pub(crate) enum Begin {
    /// Go ahead; the marker is removed when the guard drops.
    Go(Attempt),
    /// An earlier attempt at this version died while it ran alone: skip the file.
    /// Record the outcome, then call [`clear`].
    Crashed,
}

/// A running attempt (see [`begin`]).
#[derive(Debug)]
pub(crate) struct Attempt {
    marker: PathBuf,
    solo: bool,
}

fn lock() -> std::sync::MutexGuard<'static, HashMap<PathBuf, usize>> {
    IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner())
}

fn running() -> std::sync::MutexGuard<'static, Running> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// The version recorded in `marker` and whether that attempt ran alone, if any.
fn recorded(marker: &Path) -> Option<(i64, bool)> {
    let text = fs::read_to_string(marker).ok()?;
    let mut words = text.split_whitespace();
    let version = words.next()?.parse().ok()?;
    Some((version, words.next() == Some("solo")))
}

/// Join the shared attempts (waiting, bounded, while one runs alone).
fn enter_shared() {
    let deadline = Instant::now() + SOLO_WAIT;
    let mut state = running();
    while state.solo {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        state = CHANGED
            .wait_timeout(state, left)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
    state.shared += 1;
}

/// Run alone: wait (bounded) until no other attempt is in flight. `false` when that
/// did not happen in time; the caller then joins the shared attempts instead.
fn enter_solo() -> bool {
    let deadline = Instant::now() + SOLO_WAIT;
    let mut state = running();
    while state.shared > 0 || state.solo {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            state.shared += 1;
            return false;
        }
        state = CHANGED
            .wait_timeout(state, left)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
    state.solo = true;
    true
}

/// Start an attempt guarded by `marker` at `version`.
pub(crate) fn begin(marker: &Path, version: i64) -> Begin {
    let mut map = lock();
    let live = map.get(marker).copied().unwrap_or(0);
    let mut suspect = false;
    if live == 0 {
        match recorded(marker) {
            Some((v, true)) if v >= version => {
                tracing::warn!(marker = %marker.display(), "this file stopped the program while read alone; skipping it");
                return Begin::Crashed;
            }
            Some((v, false)) if v >= version => suspect = true,
            _ => {}
        }
    }
    *map.entry(marker.to_owned()).or_insert(0) += 1;
    drop(map);
    let solo = if suspect {
        tracing::info!(marker = %marker.display(), "an earlier attempt did not finish; trying the file alone");
        enter_solo()
    } else {
        enter_shared();
        false
    };
    if live == 0 {
        let text = if solo {
            format!("{version} solo")
        } else {
            version.to_string()
        };
        let written = marker
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(marker, text));
        if let Err(e) = written {
            tracing::debug!(marker = %marker.display(), error = %e, "attempt marker not written");
        }
    }
    Begin::Go(Attempt {
        marker: marker.to_owned(),
        solo,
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
        drop(map);
        let mut state = running();
        if self.solo {
            state.solo = false;
        } else {
            state.shared = state.shared.saturating_sub(1);
        }
        CHANGED.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_left_behind_is_retried_alone_then_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("sub/abc.extract");
        // A clean attempt leaves nothing behind.
        let Begin::Go(attempt) = begin(&marker, 1) else {
            panic!("fresh attempt skipped")
        };
        assert_eq!(recorded(&marker), Some((1, false)));
        drop(attempt);
        assert!(!marker.exists());

        // The process died while this file and others were read (C28): the file is
        // only a suspect, and is tried again alone.
        fs::write(&marker, "1").unwrap();
        let Begin::Go(attempt) = begin(&marker, 1) else {
            panic!("a suspect was skipped without a solo retry")
        };
        assert_eq!(recorded(&marker), Some((1, true)));
        drop(attempt);
        assert!(!marker.exists(), "it went fine alone: innocent");

        // It died while read alone: skipped from now on.
        fs::write(&marker, "1 solo").unwrap();
        assert!(matches!(begin(&marker, 1), Begin::Crashed));
        assert!(matches!(begin(&marker, 1), Begin::Crashed));
        // A newer version retries (and overwrites the marker while it runs).
        let Begin::Go(attempt) = begin(&marker, 2) else {
            panic!("new version skipped")
        };
        assert_eq!(recorded(&marker), Some((2, false)));
        drop(attempt);
        assert!(!marker.exists());

        fs::write(&marker, "1 solo").unwrap();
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

    /// C28: a suspect waits until no other attempt is in flight, and others wait
    /// while it runs.
    #[test]
    fn c28_suspects_run_alone() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other.attempt");
        let suspect = dir.path().join("suspect.attempt");
        fs::write(&suspect, "1").unwrap();
        let Begin::Go(busy) = begin(&other, 1) else {
            panic!()
        };
        let started = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&started);
        let path = suspect.clone();
        let worker = std::thread::spawn(move || {
            let Begin::Go(attempt) = begin(&path, 1) else {
                panic!()
            };
            flag.store(true, Ordering::SeqCst);
            assert_eq!(recorded(&path), Some((1, true)));
            drop(attempt);
        });
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !started.load(Ordering::SeqCst),
            "the suspect must wait for the other attempt"
        );
        drop(busy);
        worker.join().unwrap();
        assert!(started.load(Ordering::SeqCst));
        assert!(!suspect.exists());
    }
}
