//! Notices changes in the open library's folders (`[scan] watch`) and tells the UI, which
//! starts a scan when the user isn't in the middle of something (`useAutoScan.ts`).
//!
//! The operating system reports changes per folder tree; `archivist_core::scan::changes`
//! sorts out the ones that matter, a few seconds after things calmed down. Folders that
//! come back (a drive that is plugged in again) are noticed here too.

use crate::state::AppState;
use archivist_core::{
    catalog::CATALOG_FILE,
    scan::changes::{watched, Changes},
    Catalog, LibraryConfig, Roots, META_DIR,
};
use notify::{EventKind, RecursiveMode, Watcher};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
        Arc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// The library's files changed on disk: a scan would find something.
pub const CHANGED_EVENT: &str = "library://files-changed";

/// Payload of [`CHANGED_EVENT`].
#[derive(Clone, serde::Serialize)]
pub struct FilesChanged {
    pub session: u64,
}

/// How long it must be quiet before the changes are looked at (and between two looks at
/// files that are still being written).
const QUIET: Duration = Duration::from_secs(3);
/// How often to check whether an additional folder came or went.
const FOLDERS_EVERY: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_millis(200);

/// The watcher of one library opening; it stops when this is dropped.
pub struct Watch {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Bounded: looking at a network folder that went away can take long.
        let deadline = Instant::now() + Duration::from_secs(2);
        if let Some(handle) = self.handle.take() {
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
    }
}

/// Watch the folders of the library opened as `session`; `None` when it is turned off.
pub fn start<R: Runtime>(
    app: &AppHandle<R>,
    session: u64,
    roots: Roots,
    config: LibraryConfig,
) -> Option<Watch> {
    if !config.scan.watch {
        return None;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let (app, flag) = (app.clone(), stop.clone());
    let handle = std::thread::Builder::new()
        .name("archivist-watch".into())
        .spawn(move || run(&app, session, &roots, &config, &flag))
        .ok()?;
    Some(Watch {
        stop,
        handle: Some(handle),
    })
}

fn run<R: Runtime>(
    app: &AppHandle<R>,
    session: u64,
    roots: &Roots,
    config: &LibraryConfig,
    stop: &AtomicBool,
) {
    let (tx, events) = mpsc::channel();
    let mut watcher = match notify::recommended_watcher(tx) {
        Ok(watcher) => watcher,
        Err(e) => {
            eprintln!("archivist: changes to files can't be noticed ({e})");
            return;
        }
    };
    let mut active: BTreeSet<PathBuf> = BTreeSet::new();
    let mut first = true;
    let mut folders_checked: Option<Instant> = None;
    let mut changes = Changes::default();
    let mut quiet_since = Instant::now();
    while !stop.load(Ordering::Acquire) {
        if folders_checked.is_none_or(|t| t.elapsed() >= FOLDERS_EVERY) {
            folders_checked = Some(Instant::now());
            let there = watched(roots);
            for gone in active.difference(&there) {
                let _ = watcher.unwatch(gone);
                // Without the library folder there is nothing to scan with.
                if gone != roots.main() {
                    changes.report_all();
                }
            }
            for new in there.difference(&active) {
                if let Err(e) = watcher.watch(new, RecursiveMode::Recursive) {
                    eprintln!(
                        "archivist: changes in {} can't be noticed ({e})",
                        new.display()
                    );
                }
                // The scan on open covers what is there at first.
                if !first {
                    changes.report_all();
                }
            }
            active = there;
            first = false;
        }
        match events.recv_timeout(TICK) {
            Ok(event) => {
                if note(&mut changes, event) {
                    quiet_since = Instant::now();
                }
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if changes.is_empty() || quiet_since.elapsed() < QUIET {
            continue;
        }
        // Scans, Organize and look-ups first: the catalog is behind while they run.
        if app.state::<AppState>().index_hold(session) != Some(None) {
            continue;
        }
        quiet_since = Instant::now();
        // Opened for each look, so the watcher never keeps the catalog's file open.
        let found = Catalog::open_readonly(&roots.main().join(META_DIR).join(CATALOG_FILE))
            .and_then(|catalog| changes.settle(&catalog, roots, &config.scan));
        match found {
            Ok(true) if !stop.load(Ordering::Acquire) => {
                let _ = app.emit(CHANGED_EVENT, FilesChanged { session });
            }
            Ok(_) => {}
            // Asked again in a moment (the catalog may be busy or its drive away).
            Err(_) => changes.report_all(),
        }
    }
}

/// Take in what the operating system reported; whether there was anything to look at.
fn note(changes: &mut Changes, event: notify::Result<notify::Event>) -> bool {
    let Ok(event) = event else {
        // Too much at once, or a folder went away.
        changes.report_all();
        return true;
    };
    if event.need_rescan() {
        changes.report_all();
        return true;
    }
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    let mut any = false;
    for path in event.paths {
        let own = path.components().any(|c| c.as_os_str() == META_DIR);
        // A folder "changes" with every file in it, and those are reported themselves.
        let echo = matches!(event.kind, EventKind::Modify(k) if !matches!(k, notify::event::ModifyKind::Name(_)))
            && path.is_dir();
        if !own && !echo {
            changes.report(path);
            any = true;
        }
    }
    any
}
