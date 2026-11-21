//! App state: the open library and its background scan.
//!
//! The `Library` (write connection + exclusive lock) lives behind an `Arc<Mutex<_>>`
//! that the scan thread takes for the duration of a scan. Queries never touch it: they
//! use a second, read-only-by-convention `Catalog` connection on the same file, which
//! WAL lets read while the scan writes. Opening another library drops this one, which
//! cancels and joins a running scan and releases the lock.

use crate::{
    dto::{LibraryInfo, ScanProgress},
    items,
    recent::RecentStore,
};
use archivist_core::{
    catalog::CATALOG_FILE, scan::ScanPhase, Catalog, ItemFilter, Library, LibraryConfig, META_DIR,
};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, Runtime};

pub const SCAN_EVENT: &str = "scan://progress";
const NO_LIBRARY: &str = "No library is open";
/// At most ~10 progress events per second.
const EMIT_EVERY: Duration = Duration::from_millis(100);

#[derive(Default)]
pub struct AppState {
    open: Mutex<Option<OpenLibrary>>,
}

pub struct OpenLibrary {
    pub root: PathBuf,
    pub config: LibraryConfig,
    library: Arc<Mutex<Library>>,
    /// Query connection, independent of the scan's write connection.
    pub reader: Catalog,
    scan: Option<ScanTask>,
}

struct ScanTask {
    cancel: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl ScanTask {
    fn running(&self) -> bool {
        !self.finished.load(Ordering::Acquire)
    }

    fn stop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for OpenLibrary {
    fn drop(&mut self) {
        if let Some(scan) = &mut self.scan {
            scan.stop();
        }
    }
}

/// Turn core errors from opening/creating into plain sentences.
pub fn open_error(e: archivist_core::Error) -> String {
    use archivist_core::Error as E;
    match e {
        E::Locked(_) => "This folder is already open in another Archivist window.".into(),
        E::NotLibrary(_) => {
            "This folder isn't an Archivist library yet. Use “Create a library” to set it up."
                .into()
        }
        E::AlreadyLibrary(_) => {
            "This folder is already an Archivist library. Use “Open a library” instead.".into()
        }
        E::NotDirectory(p) => format!("{} isn't a folder.", p.display()),
        E::UnknownPreset(k) => format!("“{k}” isn't a known library type."),
        E::UnsupportedFormat { .. } | E::UnsupportedCatalog { .. } => {
            "This library was made by a newer version of Archivist. Please update the app.".into()
        }
        E::InvalidConfig(err) => format!("The library settings file is damaged ({err})."),
        E::Io(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            "Archivist doesn't have permission to write to this folder.".into()
        }
        other => format!("The library couldn't be opened ({other})."),
    }
}

impl OpenLibrary {
    pub fn new(library: Library) -> Result<Self, String> {
        let root = library.root().to_owned();
        let reader = Catalog::open(&root.join(META_DIR).join(CATALOG_FILE)).map_err(open_error)?;
        Ok(OpenLibrary {
            config: library.config().clone(),
            root,
            library: Arc::new(Mutex::new(library)),
            reader,
            scan: None,
        })
    }

    pub fn info(&self) -> LibraryInfo {
        LibraryInfo {
            root: self.root.clone(),
            name: self.config.name.clone(),
            kind: self.config.kind.clone(),
            levels: self.config.schema.levels.clone(),
            template: self.config.schema.template.clone(),
        }
    }

    pub fn scanning(&self) -> bool {
        self.scan.as_ref().is_some_and(ScanTask::running)
    }

    pub fn cancel_scan(&self) {
        if let Some(scan) = &self.scan {
            scan.cancel.store(true, Ordering::Release);
        }
    }

    /// Start a background scan; a no-op if one is already running.
    pub fn start_scan<R: Runtime>(&mut self, app: &AppHandle<R>) -> Result<(), String> {
        if self.scanning() {
            return Ok(());
        }
        if let Some(mut old) = self.scan.take() {
            old.stop(); // already finished; reap the thread
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let job = ScanJob {
            app: app.clone(),
            library: self.library.clone(),
            root: self.root.clone(),
            cancel: cancel.clone(),
            finished: finished.clone(),
        };
        let handle = std::thread::Builder::new()
            .name("archivist-scan".into())
            .spawn(move || job.run())
            .map_err(|e| format!("Couldn't start the scan ({e})."))?;
        self.scan = Some(ScanTask {
            cancel,
            finished,
            handle: Some(handle),
        });
        Ok(())
    }

    /// Drop the library (stopping any scan), returning its root.
    pub fn close(self) -> PathBuf {
        self.root.clone()
    }
}

struct ScanJob<R: Runtime> {
    app: AppHandle<R>,
    library: Arc<Mutex<Library>>,
    root: PathBuf,
    cancel: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
}

/// Rate-limits `scan://progress` events; phase changes always go out.
struct Throttle<R: Runtime> {
    app: AppHandle<R>,
    last: Mutex<(Option<Instant>, &'static str)>,
}

impl<R: Runtime> Throttle<R> {
    fn emit(&self, p: ScanProgress) {
        let _ = self.app.emit(SCAN_EVENT, p);
    }

    fn progress(&self, update: archivist_core::ScanProgress) {
        let phase = match update.phase {
            ScanPhase::Walking => "walking",
            ScanPhase::Hashing => "hashing",
            // Marking vanished files and wrapping up; analysis (M2) will slot in here.
            ScanPhase::Finishing => "analyzing",
        };
        {
            let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
            let due = last.0.map_or(true, |t| t.elapsed() >= EMIT_EVERY);
            if !due && last.1 == phase {
                return;
            }
            *last = (Some(Instant::now()), phase);
        }
        let total = if update.total == 0 && phase == "walking" {
            update.done // total grows while walking
        } else {
            update.total
        };
        self.emit(ScanProgress {
            done: update.done,
            total,
            current_path: update.current_path,
            ..ScanProgress::phase(phase)
        });
    }
}

impl<R: Runtime> ScanJob<R> {
    fn run(self) {
        let throttle = Throttle {
            app: self.app.clone(),
            last: Mutex::new((None, "")),
        };
        throttle.emit(ScanProgress::phase("walking"));
        let outcome = {
            let mut library = lock(&self.library);
            let before = library.catalog().stats().map(|s| s.items).unwrap_or(0);
            library
                .scan(
                    &|p: archivist_core::ScanProgress| throttle.progress(p),
                    &self.cancel,
                )
                .map_err(|e| format!("The scan stopped because of an error ({e})."))
                .and_then(|report| {
                    let catalog = library.catalog();
                    let after = catalog.stats().map_err(items::db_err)?.items;
                    let review = items::count(
                        catalog,
                        &ItemFilter {
                            status: Some("proposed".into()),
                            ..ItemFilter::default()
                        },
                    )?;
                    Ok((report, after.saturating_sub(before), review, after))
                })
        };
        let event = match outcome {
            Ok((report, _, _, _)) if report.cancelled => ScanProgress::phase("cancelled"),
            Ok((report, new_items, needs_review, items)) => {
                if let Some(store) = self.app.try_state::<RecentStore>() {
                    store.update(&self.root, None, Some(items));
                }
                let files = (report.added
                    + report.renamed
                    + report.changed
                    + report.unchanged
                    + report.duplicates
                    + report.pending) as u64;
                ScanProgress {
                    done: files,
                    total: files,
                    new_items,
                    needs_review,
                    ..ScanProgress::phase("done")
                }
            }
            Err(error) => ScanProgress {
                error: Some(error),
                ..ScanProgress::phase("error")
            },
        };
        self.finished.store(true, Ordering::Release);
        throttle.emit(event);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl AppState {
    pub fn guard(&self) -> MutexGuard<'_, Option<OpenLibrary>> {
        lock(&self.open)
    }

    /// Run `f` on the open library, or fail with "No library is open".
    pub fn with<T>(
        &self,
        f: impl FnOnce(&mut OpenLibrary) -> Result<T, String>,
    ) -> Result<T, String> {
        match self.guard().as_mut() {
            Some(open) => f(open),
            None => Err(NO_LIBRARY.into()),
        }
    }

    /// Replace the open library (dropping the previous one first so its lock is free).
    pub fn replace(
        &self,
        open: impl FnOnce() -> Result<OpenLibrary, String>,
    ) -> Result<LibraryInfo, String> {
        let mut guard = self.guard();
        drop(guard.take());
        let lib = open()?;
        let info = lib.info();
        *guard = Some(lib);
        Ok(info)
    }

    pub fn close(&self) -> Option<PathBuf> {
        self.guard().take().map(OpenLibrary::close)
    }
}
