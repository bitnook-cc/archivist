//! Suggesting again after the user placed something (the core's
//! `Library::refresh_suggestions`), in the background: the pass goes over every undecided
//! item and takes seconds in a large library, so the command that placed the item answers
//! first and the pass follows once the user pauses. Several placements share one pass.
//!
//! The pass holds the library, but gives way: whoever wants the library through
//! [`ResortTask::take`] stops it (it writes nothing until it is finished) and it starts
//! over later. A pass still owed when the library closes is made up by the scan on open,
//! whose analysis does the same.

use crate::state::{apply_pending, lock, try_lock, ReadingOp};
use archivist_core::Library;
use serde::Serialize;
use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Runtime};

/// The suggestions follow the last placements now: lists and counts changed.
pub const SUGGESTED_EVENT: &str = "library://suggested";
/// How long after the last placement the pass starts.
const PAUSE: Duration = Duration::from_millis(1500);

/// Payload of [`SUGGESTED_EVENT`].
#[derive(Debug, Clone, Serialize)]
pub struct Suggested {
    pub session: u64,
}

#[derive(Default)]
pub struct ResortTask {
    state: Mutex<Owed>,
    wake: Condvar,
    /// Stops the pass that is running.
    cancel: AtomicBool,
    /// How many wait for the library in [`ResortTask::take`].
    waiting: AtomicUsize,
}

#[derive(Default)]
struct Owed {
    /// When the owed pass may start; `None` when the suggestions are up to date.
    due: Option<Instant>,
    working: bool,
    stopped: bool,
    handle: Option<JoinHandle<()>>,
}

impl ResortTask {
    /// Take the library, stopping a pass that holds it.
    pub fn take<'a>(&self, library: &'a Mutex<Library>) -> MutexGuard<'a, Library> {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        self.cancel.store(true, Ordering::SeqCst);
        let guard = lock(library);
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        guard
    }

    /// Something was placed: suggest again once nothing more follows for a moment.
    pub fn schedule<R: Runtime>(
        self: &Arc<Self>,
        app: &AppHandle<R>,
        session: u64,
        library: &Arc<Mutex<Library>>,
        reading: &Arc<Mutex<Vec<ReadingOp>>>,
    ) {
        let mut owed = lock(&self.state);
        if owed.stopped {
            return;
        }
        owed.due = Some(Instant::now() + PAUSE);
        self.wake.notify_all();
        if owed.working {
            return;
        }
        let (task, app) = (self.clone(), app.clone());
        let (library, reading) = (library.clone(), reading.clone());
        let spawned = std::thread::Builder::new()
            .name("archivist-suggest".into())
            .spawn(move || {
                while task.wait() {
                    if task.pass(&library, &reading) {
                        let _ = app.emit(SUGGESTED_EVENT, Suggested { session });
                    }
                }
            });
        match spawned {
            Ok(handle) => {
                owed.working = true;
                owed.handle = Some(handle);
            }
            Err(e) => eprintln!("archivist: could not start suggesting again: {e}"),
        }
    }

    /// Make up an owed pass now, for a caller that holds the library and builds on its
    /// result.
    pub fn settle(&self, library: &mut Library) -> archivist_core::Result<()> {
        if lock(&self.state).due.is_some() {
            library.refresh_suggestions()?;
            lock(&self.state).due = None;
        }
        Ok(())
    }

    /// Stop for good and wait for the worker (the library closes).
    pub fn stop(&self) {
        let handle = {
            let mut owed = lock(&self.state);
            owed.stopped = true;
            owed.handle.take()
        };
        self.cancel.store(true, Ordering::SeqCst);
        self.wake.notify_all();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }

    /// Wait until a pass is due. `false` when none is owed any more: the worker ends.
    fn wait(&self) -> bool {
        let mut owed = lock(&self.state);
        loop {
            let now = Instant::now();
            match owed.due {
                Some(due) if !owed.stopped && due > now => {
                    owed = self
                        .wake
                        .wait_timeout(owed, due - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
                Some(_) if !owed.stopped => return true,
                _ => {
                    owed.working = false;
                    return false;
                }
            }
        }
    }

    /// One pass. Whether it finished; else it is due again (or not owed any more).
    fn pass(&self, library: &Mutex<Library>, reading: &Mutex<Vec<ReadingOp>>) -> bool {
        // A scan, Organize or look-ups hold the library: try again later.
        let Some(mut library) = try_lock(library) else {
            self.later();
            return false;
        };
        self.cancel.store(false, Ordering::SeqCst);
        // Whoever asked before the line above still waits: they go first.
        if self.waiting.load(Ordering::SeqCst) > 0 {
            drop(library);
            self.later();
            return false;
        }
        {
            let mut owed = lock(&self.state);
            if owed.stopped || owed.due.is_none() {
                return false;
            }
            // An interrupted Organize is decided first; the scan after it suggests again.
            if library.ensure_no_pending_organize().is_err() {
                owed.due = None;
                return false;
            }
        }
        let done = catch_unwind(AssertUnwindSafe(|| {
            library.refresh_suggestions_until(&self.cancel)
        }));
        // Reading progress that found the library taken (see `OpenLibrary::reading_write`).
        apply_pending(reading, library.catalog());
        if matches!(&done, Ok(Ok(report)) if report.cancelled) {
            drop(library);
            self.later();
            return false;
        }
        if let Ok(Err(e)) = &done {
            eprintln!("archivist: could not suggest again: {e}");
        }
        // Still holding the library, so nothing was placed since the pass read it. A
        // failed pass is not repeated: the next placement or scan tries again.
        lock(&self.state).due = None;
        matches!(done, Ok(Ok(_)))
    }

    /// Try again in a while, unless someone made the pass up meanwhile.
    fn later(&self) {
        if let Some(due) = &mut lock(&self.state).due {
            *due = Instant::now() + PAUSE;
        }
    }
}
