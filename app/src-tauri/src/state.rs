//! App state: the open library and the background work on it.
//!
//! The `Library` (write connection + exclusive lock) lives behind an `Arc<Mutex<_>>`
//! that background work takes for its duration: a scan (followed by analysis) on its
//! own thread, or an Organize run (apply, undo, resume, rollback) on the command's
//! thread. Queries never touch it: they use a second, read-only `Catalog` connection
//! on the same file, which WAL lets read while the scan writes.
//!
//! The state mutex (`AppState::open`) is only held for short bookkeeping. Opening
//! another library opens the new one first and swaps on success; the old one is dropped
//! *outside* the mutex (dropping cancels and joins its scan and releases its lock), so
//! a long file never blocks other commands.
//!
//! Review and ontology changes go through [`OpenLibrary::write`] and are refused while
//! a scan or an Organize run is going on.
//!
//! Look-ups (tag providers, `lookups.rs`) run like a scan: on their own thread holding the
//! library, started by `providers_run` or by the scan thread after a scan when the library asks
//! for it (`[providers] auto`). Writes, scans and Organize are refused meanwhile.
//!
//! Suggesting again after a placement (`resort.rs`) holds the library too, but gives way to
//! everything else, so nothing is refused or waits meanwhile.
//!
//! Four helpers never take the library lock: the heartbeat (a `StampHandle`), so the
//! machine stamp stays fresh during long scans and Organize runs, the thumbnail
//! worker (`thumbs::ThumbWorker`), which renders covers after each scan, cloud
//! requests (`cloud::CloudTask`: downloads and freeing up space), which only wait for
//! the cloud app and then ask for a rescan, and search inside books
//! (`indexing::IndexTask`), which reads the text of the library's books after each scan
//! with a read-only handle of its own and the index lock.

use crate::{
    cloud::CloudTask,
    dto::{LibraryInfo, Lookups, ScanProgress},
    indexing::{IndexTask, Target},
    items,
    lookups::{self, LookupTask},
    organize,
    reader::Books,
    recent::RecentStore,
    resort::ResortTask,
    thumbs::{ThumbJob, ThumbWorker},
};
use archivist_core::{
    catalog::CATALOG_FILE, scan::ScanPhase, AnalysisPhase, AnalysisProgress, Catalog, ItemFilter,
    Library, LibraryConfig, LibraryWarning, Plan, ProviderScope, Roots, StampHandle, META_DIR,
};
use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Mutex, MutexGuard, TryLockError,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, Runtime};

pub const SCAN_EVENT: &str = "scan://progress";
pub const NO_LIBRARY: &str = "No library is open";
/// Writes wait for the scan thread, which holds the library while it scans and sorts.
pub const BUSY: &str =
    "Archivist is still sorting your files. You can make changes as soon as it's done.";
/// Organize is refused while a scan runs.
pub const SCANNING_ORGANIZE: &str =
    "Archivist is still looking through your files. You can organize as soon as it's done.";
/// Everything that would disturb an Organize run is refused while it runs.
pub const ORGANIZING: &str =
    "Archivist is organizing your files right now. Please wait until it's finished.";
pub const NOT_FOUND: &str =
    "That folder can't be found. If it's on an external drive, check that the drive is connected.";
/// At most ~10 progress events per second.
const EMIT_EVERY: Duration = Duration::from_millis(100);
/// How many unreadable paths a `done` event names.
const ERROR_PATHS: usize = 5;
/// How many files whose details could not be read a finished scan lists.
const DETAIL_PATHS: usize = 50;

/// A command named a library opening that is no longer the open one (S13).
pub const SWITCHED: &str =
    "Another library was opened in the meantime, so nothing was changed. Please try again.";
/// How long closing a library waits for its scan thread to end.
const SCAN_STOP_WAIT: Duration = Duration::from_secs(10);

/// Numbers library openings (`OpenLibrary::session`), unique for the app's lifetime.
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

/// Test hook (see `testing::hold_scans`): scans wait at the start while this is set.
pub static HOLD_SCANS: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
pub struct AppState {
    open: Mutex<Option<OpenLibrary>>,
    /// The open library's session and its scan's cancel switch, outside the state
    /// mutex: Cancel must never wait for a command that holds it (or for a query that
    /// command waits for).
    scan_switch: Mutex<Option<(u64, ScanSwitch)>>,
    /// Folders the user chose in a native folder dialog this session. `library_create`
    /// only accepts these, `library_open` these and the recent list (S9).
    picked: Mutex<Vec<PathBuf>>,
}

/// An Organize run in progress (shared with the command that runs it).
#[derive(Default)]
pub struct FilingFlag {
    running: AtomicBool,
    pub cancel: AtomicBool,
}

pub struct OpenLibrary {
    /// This opening of the library (S13): mutating commands name it and are refused when
    /// it is not the open one any more; events carry it.
    pub session: u64,
    pub root: PathBuf,
    /// `root` and the additional folders, as they are on this computer.
    pub roots: Roots,
    pub config: LibraryConfig,
    library: Arc<Mutex<Library>>,
    /// Query connection, independent of the scan's write connection.
    /// Behind its own mutex, so a long query never holds the state mutex (S15): commands
    /// clone the handle ([`OpenLibrary::read_handle`]) and query outside it.
    reader: Arc<Mutex<Catalog>>,
    pub warnings: Vec<LibraryWarning>,
    scan: Option<ScanTask>,
    /// Keeps this machine's stamp fresh (D2) until the library is dropped.
    heartbeat: Option<Heartbeat>,
    filing: Arc<FilingFlag>,
    /// The plan last shown in the preview; `plan_apply` must name it.
    pub plan: Option<Plan>,
    /// The left-behind folders the user was shown last; a clean-up takes only these.
    pub leftovers: Option<archivist_core::leftovers::Leftovers>,
    /// Renders cover thumbnails in the background after scans.
    thumbs: Arc<ThumbWorker>,
    /// The scan on open was held back because a journal was interrupted; it starts once
    /// the user resumed or rolled back.
    scan_deferred: bool,
    /// Asking look-ups (tag providers) in the background, and their last listing.
    lookups: Arc<LookupTask>,
    /// Books open in the reader, by token (they close with the library).
    pub books: Books,
    /// Reading changes waiting for the library (busy with a scan, Organize or look-ups).
    /// Shared with the scan thread, which writes them when it lets go of the library.
    reading_pending: Arc<Mutex<Vec<ReadingOp>>>,
    /// Suggests again after placements, in the background (`resort.rs`).
    resort: Arc<ResortTask>,
    /// A download or "free up space" request (it needs no library lock).
    pub cloud: Arc<CloudTask>,
    /// Notices changes in the library's folders (`watch.rs`).
    watch: Option<crate::watch::Watch>,
    /// Search inside books: indexing passes after scans (no library lock).
    indexing: Arc<IndexTask>,
    /// Background work was stopped already ([`OpenLibrary::into_library`]).
    stopped: bool,
    /// The running (or last) scan's cancel flag, for [`AppState::cancel_scan`].
    scan_switch: ScanSwitch,
}

/// The cancel flag of an opening's current scan (`None` before its first scan). Shared
/// by [`OpenLibrary`] and [`AppState`] so `scan_cancel` needs no state mutex.
type ScanSwitch = Arc<Mutex<Option<Arc<AtomicBool>>>>;

struct ScanTask {
    cancel: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    /// Set when the library is closed or replaced: the scan stops quietly (no events
    /// that the next library's UI would mistake for its own).
    detached: Arc<AtomicBool>,
    /// The last progress event, for `scan_status`: the terminal one once it finished.
    last: Arc<Mutex<Option<ScanProgress>>>,
    handle: Option<JoinHandle<()>>,
}

impl ScanTask {
    fn running(&self) -> bool {
        !self.finished.load(Ordering::Acquire)
    }

    /// No further events (the library is being closed or replaced).
    fn detach(&self) {
        self.detached.store(true, Ordering::Release);
        self.cancel.store(true, Ordering::Release);
    }

    /// Cancel and wait for the thread, at most `wait` (S4); a thread that takes longer
    /// is left to finish on its own.
    fn stop(&mut self, wait: Duration) {
        self.detach();
        if let Some(handle) = self.handle.take() {
            let deadline = Instant::now() + wait;
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for OpenLibrary {
    fn drop(&mut self) {
        self.stop_all();
    }
}

impl OpenLibrary {
    /// Stop everything that works on this opening (scan, Organize, look-ups, cloud,
    /// thumbnails, indexing, heartbeat) and wait until no worker holds the library any
    /// more. Closing the library does this when it is dropped; deleting it does it
    /// first ([`OpenLibrary::into_library`]). Runs once.
    fn stop_all(&mut self) {
        if std::mem::replace(&mut self.stopped, true) {
            return;
        }
        self.watch = None;
        self.filing.cancel.store(true, Ordering::Release);
        self.lookups.cancel();
        self.resort.stop();
        self.cloud.detach();
        self.indexing.detach();
        if let Some(scan) = &mut self.scan {
            scan.stop(SCAN_STOP_WAIT);
        }
        // After the scan: a finishing scan may still hand the worker a job (or start
        // look-ups). A request in flight may hold the library a little longer.
        self.lookups.stop(Duration::from_secs(3));
        self.thumbs.stop();
        // After the scan: a finishing scan may still trigger a pass (it is detached, so
        // that is a no-op). The pass lets go of the index lock before this returns.
        self.indexing.stop();
        if let Some(hb) = self.heartbeat.take() {
            hb.stop.store(true, Ordering::Release);
            if let Some(handle) = hb.handle {
                let _ = handle.join();
            }
        }
        // An Organize/undo or look-up thread may have sent its final event but not yet
        // dropped its handle on the library. Wait (bounded) until we hold the only one,
        // so the library lock is released by the time close returns and reopening
        // straight away works.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while Arc::strong_count(&self.library) > 1 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        // Reading progress that waited for the library is written now (also after a
        // worker panicked and poisoned the lock, S18).
        if let Some(library) = try_lock(&self.library) {
            apply_pending(&self.reading_pending, library.catalog());
        }
    }

    /// Stop this opening like closing it does, and hand over the `Library` itself (to
    /// delete it). `None` when a worker still holds it after the wait (the library is
    /// closed then).
    pub fn into_library(mut self) -> Option<Library> {
        self.stop_all();
        let library = self.library.clone();
        drop(self);
        Arc::try_unwrap(library)
            .ok()
            .map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()))
    }
}

/// A change to reading status or progress (they wait while the library is busy).
#[derive(Debug, Clone)]
pub enum ReadingOp {
    /// The reader opened the item.
    Opened(String),
    Progress(String, archivist_core::catalog::ReadingUpdate),
    /// The user chose a status.
    Set(String, String),
    /// A reader preference (`None` removes it).
    Pref(String, Option<String>),
}

impl ReadingOp {
    /// Write it; returns the item's reading status (empty for a preference).
    fn apply(&self, catalog: &Catalog) -> archivist_core::Result<String> {
        match self {
            ReadingOp::Opened(uid) => catalog.reading_opened(uid),
            ReadingOp::Progress(uid, update) => catalog.reading_progress_save(uid, update),
            ReadingOp::Set(uid, status) => {
                catalog.reading_set(uid, status).map(|()| status.clone())
            }
            ReadingOp::Pref(key, value) => catalog
                .reading_pref_set(key, value.as_deref())
                .map(|()| String::new()),
        }
    }

    /// The status it would leave, from `current`, without writing.
    fn predict(&self, current: &str) -> String {
        use archivist_core::catalog::reading::{advance, READ, READING};
        match self {
            ReadingOp::Opened(_) => advance(current, READING),
            ReadingOp::Progress(_, u) => advance(current, if u.finished { READ } else { READING }),
            ReadingOp::Set(_, status) => status.clone(),
            ReadingOp::Pref(..) => current.to_owned(),
        }
    }

    fn uid(&self) -> Option<&str> {
        match self {
            ReadingOp::Opened(uid) | ReadingOp::Progress(uid, _) | ReadingOp::Set(uid, _) => {
                Some(uid)
            }
            ReadingOp::Pref(..) => None,
        }
    }
}

/// Told the host of the computer that took the library over.
type OnLost = Arc<Mutex<Option<Box<dyn Fn(String) + Send>>>>;

struct Heartbeat {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    stamp: StampHandle,
    on_lost: OnLost,
}

/// One heartbeat. `true` when the library was taken over by another computer: the
/// heartbeat stops and `on_lost` hears about it (once).
fn beat(stamp: &StampHandle, on_lost: &OnLost) -> bool {
    match stamp.heartbeat() {
        Err(archivist_core::Error::TakenOver { host }) => {
            if let Some(tell) = lock(on_lost).take() {
                tell(host);
            }
            true
        }
        // A failed write (disk busy, share offline) is retried next minute.
        _ => false,
    }
}

/// Refresh the machine stamp about every `HEARTBEAT_EVERY` (D2) through a
/// `StampHandle`, which needs no library lock: it keeps going while a long scan or
/// Organize run holds the library. Stops with the library, or once another computer
/// took the library over.
fn start_heartbeat(stamp: StampHandle) -> Option<Heartbeat> {
    let stop = Arc::new(AtomicBool::new(false));
    let on_lost: OnLost = Arc::default();
    let flag = stop.clone();
    let (beating, told) = (stamp.clone(), on_lost.clone());
    let handle = std::thread::Builder::new()
        .name("archivist-heartbeat".into())
        .spawn(move || {
            let every = archivist_core::stamp::HEARTBEAT_EVERY;
            let mut last = Instant::now();
            while !flag.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(250));
                if last.elapsed() < every {
                    continue;
                }
                if !beating.is_open() || beat(&beating, &told) {
                    break;
                }
                last = Instant::now();
            }
        })
        .ok()?;
    Some(Heartbeat {
        stop,
        handle: Some(handle),
        stamp,
        on_lost,
    })
}

pub const TAKEN_OVER_EVENT: &str = "library://taken-over";

/// Payload of [`TAKEN_OVER_EVENT`].
#[derive(Clone, serde::Serialize)]
pub struct TakenOver {
    pub session: u64,
    pub host: String,
}

/// Another computer took library `session` over: say so and close it here (on another
/// thread: closing joins the heartbeat thread this is called from).
fn taken_over<R: Runtime>(app: &AppHandle<R>, session: u64, host: String) {
    let _ = app.emit(TAKEN_OVER_EVENT, TakenOver { session, host });
    let app = app.clone();
    std::thread::spawn(move || {
        if app.state::<AppState>().close_session(session) {
            crate::menu::set_library_open(&app, false);
        }
    });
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
        E::Io(err) if err.kind() == std::io::ErrorKind::NotFound => NOT_FOUND.into(),
        other => format!("The library couldn't be opened ({other})."),
    }
}

/// Turn core errors from deleting a library into plain sentences.
pub fn delete_error(e: archivist_core::Error) -> String {
    use archivist_core::Error as E;
    match e {
        E::DeleteOrganizePending { .. } | E::OrganizePending { .. } | E::InvalidJournal(_) => {
            "An Organize run was interrupted. Finish or undo it first, so no half-moved files are lost.".into()
        }
        E::DeleteOpenElsewhere { host, .. } => {
            format!("This library is open on {host}. Close it there first.")
        }
        E::TakenOver { host } => {
            format!("This library was opened on {host}. It can't be deleted from here.")
        }
        E::IndexBusy(_) => "The search index of this library is being updated by another program. Try again when it's done.".into(),
        E::DeleteFailed { .. } => "A program is using the library's .archivist folder (a sync app or an open window). Close it and try again.".into(),
        other => format!("The library couldn't be deleted ({other})."),
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `try_lock` that also takes a lock a panicking worker poisoned (S18): `None` only
/// while someone holds it.
pub(crate) fn try_lock<T>(m: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match m.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Write the reading changes that waited for the library.
pub(crate) fn apply_pending(pending: &Mutex<Vec<ReadingOp>>, catalog: &Catalog) {
    for op in lock(pending).drain(..) {
        if let Err(e) = op.apply(catalog) {
            eprintln!("archivist: reading progress not saved ({e})");
        }
    }
}

/// Releases the Organize flag when a run ends, however it ends.
pub struct FilingRun {
    library: Arc<Mutex<Library>>,
    resort: Arc<ResortTask>,
    flag: Arc<FilingFlag>,
}

impl FilingRun {
    /// Run `f` with the library and the cancel flag.
    pub fn run<T>(
        &self,
        f: impl FnOnce(&mut Library, &AtomicBool) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut library = self.resort.take(&self.library);
        catch_unwind(AssertUnwindSafe(|| f(&mut library, &self.flag.cancel)))
            .unwrap_or_else(|_| Err(organize::PANIC.into()))
    }
}

impl Drop for FilingRun {
    fn drop(&mut self) {
        self.flag.running.store(false, Ordering::Release);
    }
}

impl OpenLibrary {
    pub fn new(mut library: Library) -> Result<Self, String> {
        // The PDF helper: covers, and also PDF details in analysis and look-up text.
        library.set_renderer(crate::thumbs::renderer());
        let root = library.root().to_owned();
        let roots = library.roots().clone();
        // Read-only: no migrations, and it can never take the write lock away from a scan.
        let reader =
            Catalog::open_readonly(&root.join(META_DIR).join(CATALOG_FILE)).map_err(open_error)?;
        let warnings = library.warnings().to_vec();
        let config = library.config().clone();
        let heartbeat = start_heartbeat(library.stamp_handle());
        let library = Arc::new(Mutex::new(library));
        Ok(OpenLibrary {
            session: NEXT_SESSION.fetch_add(1, Ordering::Relaxed),
            config,
            warnings,
            root,
            roots,
            heartbeat,
            library,
            reader: Arc::new(Mutex::new(reader)),
            scan: None,
            filing: Arc::default(),
            plan: None,
            leftovers: None,
            thumbs: Arc::default(),
            scan_deferred: false,
            lookups: Arc::default(),
            books: Books::default(),
            reading_pending: Arc::default(),
            resort: Arc::default(),
            cloud: Arc::default(),
            watch: None,
            indexing: Arc::default(),
            stopped: false,
            scan_switch: Arc::default(),
        })
    }

    /// Search inside books for this opening (`indexing.rs`).
    pub fn indexing(&self) -> Arc<IndexTask> {
        self.indexing.clone()
    }

    /// What an indexing pass of this opening reads.
    pub fn index_target(&self) -> Target {
        Target {
            root: self.root.clone(),
            id: self.config.id.clone(),
            session: self.session,
        }
    }

    /// What an indexing pass waits for in the app (`scan`, `organize`, `lookups`).
    pub fn index_hold(&self) -> Option<&'static str> {
        if self.scanning() {
            Some("scan")
        } else if self.organizing() {
            Some("organize")
        } else if self.looking_up() {
            Some("lookups")
        } else {
            None
        }
    }

    /// Write a reading change now, or keep it until the library is free. Returns the
    /// item's reading status as it is (or will be) after the change.
    pub fn reading_write(&mut self, op: ReadingOp) -> String {
        if self.idle().is_ok() {
            if let Some(library) = try_lock(&self.library) {
                apply_pending(&self.reading_pending, library.catalog());
                match op.apply(library.catalog()) {
                    Ok(status) => return status,
                    Err(e) => eprintln!("archivist: reading progress not saved ({e})"),
                }
            }
        }
        let current = op
            .uid()
            .map(|uid| self.reading_status(uid))
            .unwrap_or_default();
        let status = op.predict(&current);
        lock(&self.reading_pending).push(op);
        status
    }

    /// Set the status of several items at once ("Mark as watched"), now or when the
    /// library is free.
    pub fn reading_set_many(&mut self, uids: &[String], status: &str) -> Result<(), String> {
        if self.idle().is_ok() {
            if let Some(library) = try_lock(&self.library) {
                apply_pending(&self.reading_pending, library.catalog());
                return library
                    .catalog()
                    .reading_set_many(uids, status)
                    .map(|_| ())
                    .map_err(|e| format!("The status couldn't be saved ({e})."));
            }
        }
        lock(&self.reading_pending).extend(
            uids.iter()
                .map(|uid| ReadingOp::Set(uid.clone(), status.to_owned())),
        );
        Ok(())
    }

    /// Write the reading changes that waited, if the library is free now.
    pub fn reading_flush(&mut self) {
        if lock(&self.reading_pending).is_empty() || self.idle().is_err() {
            return;
        }
        if let Some(library) = try_lock(&self.library) {
            apply_pending(&self.reading_pending, library.catalog());
        }
    }

    /// The reading status of `uid`, counting changes that wait.
    pub fn reading_status(&self, uid: &str) -> String {
        let stored = self
            .read()
            .reading_status(uid)
            .unwrap_or_else(|_| archivist_core::catalog::reading::UNMARKED.to_owned());
        lock(&self.reading_pending)
            .iter()
            .filter(|op| op.uid() == Some(uid))
            .fold(stored, |status, op| op.predict(&status))
    }

    /// Where the reader left off in `uid`, counting a position that waits.
    pub fn reading_progress(&self, uid: &str) -> Option<String> {
        let waiting = lock(&self.reading_pending)
            .iter()
            .rev()
            .find_map(|op| match op {
                ReadingOp::Progress(u, update) if u == uid => Some(update.position.clone()),
                _ => None,
            });
        waiting.or_else(|| {
            self.read()
                .reading_progress(uid)
                .ok()
                .flatten()
                .map(|p| p.position)
        })
    }

    /// A reader preference, counting one that waits.
    pub fn reading_pref(&self, key: &str) -> Option<String> {
        let waiting = lock(&self.reading_pending)
            .iter()
            .rev()
            .find_map(|op| match op {
                ReadingOp::Pref(k, value) if k == key => Some(value.clone()),
                _ => None,
            });
        match waiting {
            Some(value) => value,
            None => self.read().reading_pref(key).ok().flatten(),
        }
    }

    /// The query connection (blocks while another query runs on it).
    pub fn read(&self) -> MutexGuard<'_, Catalog> {
        lock(&self.reader)
    }

    /// The query connection, to use after letting go of the state mutex (S15).
    pub fn read_handle(&self) -> Arc<Mutex<Catalog>> {
        self.reader.clone()
    }

    pub fn info(&self) -> LibraryInfo {
        LibraryInfo {
            root: self.root.clone(),
            name: self.config.name.clone(),
            kind: self.config.kind.clone(),
            levels: self.config.schema.levels.clone(),
            tag_levels: self.config.schema.tag_levels.clone(),
            template: self.config.schema.template.clone(),
            organize: self.config.filing.mode == archivist_core::FilingMode::Move,
            types: self.config.types.list.clone(),
            hidden_types: self.config.types.hidden.clone(),
            extensions: self.config.scan.extensions.clone(),
            warnings: self.warnings.clone(),
            session: self.session,
        }
    }

    /// When another computer takes this library over (its stamp replaced ours), tell the
    /// webview (`library://taken-over`) and close the library here.
    pub fn watch_takeover<R: Runtime>(&self, app: &AppHandle<R>) {
        let Some(hb) = &self.heartbeat else {
            return;
        };
        let (app, session) = (app.clone(), self.session);
        *lock(&hb.on_lost) = Some(Box::new(move |host| taken_over(&app, session, host)));
    }

    /// Check the stamp now instead of at the next heartbeat (tests).
    pub fn heartbeat_now(&self) {
        if let Some(hb) = &self.heartbeat {
            beat(&hb.stamp, &hb.on_lost);
        }
    }

    /// Refuse a change meant for another opening of a library (S13). `None`: the caller
    /// named none (tests, or a command without one).
    pub fn check_session(&self, session: Option<u64>) -> Result<(), String> {
        match session {
            Some(s) if s != self.session => Err(SWITCHED.into()),
            _ => Ok(()),
        }
    }

    /// Stop sending events: this library is being replaced or closed. Quick (flags only),
    /// so it runs under the state mutex the moment the switch happens (S13, S18).
    fn detach_events(&self) {
        if let Some(scan) = &self.scan {
            scan.detach();
        }
        self.lookups.stop(Duration::ZERO);
        self.cloud.detach();
        self.indexing.detach();
    }

    pub fn scanning(&self) -> bool {
        self.scan.as_ref().is_some_and(ScanTask::running)
    }

    pub fn organizing(&self) -> bool {
        self.filing.running.load(Ordering::Acquire)
    }

    /// Look-ups are being asked (they hold the library).
    pub fn looking_up(&self) -> bool {
        self.lookups.running()
    }

    pub fn lookups(&self) -> &LookupTask {
        &self.lookups
    }

    /// Start asking the allowed look-ups about `scope` in the background
    /// (`providers://progress`). A no-op while a run is going on.
    pub fn start_lookups<R: Runtime>(
        &mut self,
        app: &AppHandle<R>,
        scope: ProviderScope,
    ) -> Result<(), String> {
        if self.organizing() {
            return Err(ORGANIZING.into());
        }
        if self.scanning() {
            return Err(lookups::SCANNING.into());
        }
        if self.looking_up() {
            return Ok(());
        }
        if lookups::ready_count(app, self.lib())? == 0 {
            return Err(lookups::none_ready(app, self.lib()));
        }
        if !self.lookups.claim() {
            return Ok(());
        }
        self.plan = None;
        lookups::spawn(
            app,
            self.library.clone(),
            self.lookups.clone(),
            scope,
            false,
        )
    }

    /// Root and id of this library, for look-up commands (no library lock).
    pub fn lib(&self) -> lookups::Lib<'_> {
        lookups::Lib {
            root: &self.root,
            id: &self.config.id,
        }
    }

    /// The look-ups with this computer's status. Needs no library lock, so it answers
    /// while a scan or Organize run holds the library; `busy` is set while a look-up
    /// run is going on (changes wait until it's done).
    pub fn lookups_list<R: Runtime>(&self, app: &AppHandle<R>) -> Result<Lookups, String> {
        Ok(Lookups {
            lookups: lookups::describe(app, self.lib())?,
            auto: lookups::auto_on(app, self.lib()),
            busy: self.looking_up(),
        })
    }

    /// Change the look-up settings through `f` (refused while a look-up run is going
    /// on), then list them.
    pub fn lookups_change<R: Runtime, T>(
        &self,
        app: &AppHandle<R>,
        f: impl FnOnce(lookups::Lib) -> Result<T, String>,
    ) -> Result<(T, Lookups), String> {
        if self.looking_up() {
            return Err(lookups::LOOKING_UP.into());
        }
        let out = f(self.lib())?;
        Ok((out, self.lookups_list(app)?))
    }

    /// The scan's latest progress; once it finished, its terminal event (S18: a fast
    /// first scan can end before the webview listens). `None` before the first scan.
    pub fn scan_status(&self) -> Option<ScanProgress> {
        self.scan.as_ref().and_then(|s| lock(&s.last).clone())
    }

    pub fn cancel_scan(&self) {
        if let Some(scan) = &self.scan {
            scan.cancel.store(true, Ordering::Release);
        }
    }

    pub fn cancel_filing(&self) {
        self.filing.cancel.store(true, Ordering::Release);
    }

    /// Applied plans (journals), newest first. Read from the journal files, which needs
    /// no library lock, so it answers while a scan or Organize run holds the library.
    pub fn history(&self) -> Vec<archivist_core::HistoryEntry> {
        archivist_core::history_at(&self.root).unwrap_or_default()
    }

    /// Journal copies under another file name (`Library::stray_journals`); empty while
    /// background work holds the library.
    pub fn journal_strays(&self) -> Vec<String> {
        try_lock(&self.library)
            .and_then(|lib| lib.stray_journals().ok())
            .unwrap_or_default()
    }

    pub fn pending(&self) -> Vec<archivist_core::HistoryEntry> {
        self.history()
            .into_iter()
            .filter(organize::is_pending)
            .collect()
    }

    /// The first scan after opening: held back while a journal is interrupted, so the
    /// scan does not record half-moved files before the user decided what to do. Covers
    /// are rendered after the scan, or right away when it is held back.
    pub fn start_first_scan<R: Runtime>(&mut self, app: &AppHandle<R>) -> Result<(), String> {
        if self.pending().is_empty() {
            self.start_scan(app, false)
        } else {
            self.scan_deferred = true;
            self.start_thumbs(app);
            // No scan to wait for: indexing starts now (it waits while Organize runs).
            self.indexing.trigger(app, &self.index_target());
            Ok(())
        }
    }

    /// Render missing cover thumbnails in the background (the library is only needed
    /// briefly, to list the covers). A no-op while busy: the next scan does it.
    pub fn start_thumbs<R: Runtime>(&self, app: &AppHandle<R>) {
        if self.organizing() || self.scanning() || self.looking_up() {
            return;
        }
        if let Ok(job) = ThumbJob::collect(&self.resort.take(&self.library)) {
            self.thumbs.start(app, job);
        }
    }

    /// Start the held-back scan once nothing is interrupted any more.
    pub fn start_deferred_scan<R: Runtime>(&mut self, app: &AppHandle<R>) -> Result<(), String> {
        if self.scan_deferred && self.pending().is_empty() {
            self.scan_deferred = false;
            self.start_scan(app, false)?;
        }
        Ok(())
    }

    /// Watch the library's folders for changes from now on, as its settings say.
    pub fn start_watch<R: Runtime>(&mut self, app: &AppHandle<R>) {
        self.watch = None;
        self.watch =
            crate::watch::start(app, self.session, self.roots.clone(), self.config.clone());
    }

    /// Start a background scan; a no-op if one is already running. With
    /// `confirm_missing`, vanished files are marked missing even when most of the
    /// library vanished at once (the user confirmed it).
    pub fn start_scan<R: Runtime>(
        &mut self,
        app: &AppHandle<R>,
        confirm_missing: bool,
    ) -> Result<(), String> {
        self.start_scan_as(app, confirm_missing, false)
    }

    /// [`Self::start_scan`]; `auto`: started by itself after files changed, which the UI
    /// shows less of.
    pub fn start_scan_as<R: Runtime>(
        &mut self,
        app: &AppHandle<R>,
        confirm_missing: bool,
        auto: bool,
    ) -> Result<(), String> {
        if self.scanning() {
            return Ok(());
        }
        if self.organizing() {
            return Err(ORGANIZING.into());
        }
        if self.looking_up() {
            return Err(lookups::LOOKING_UP.into());
        }
        // The core refuses scans while an organize is interrupted; say so up front.
        if !self.pending().is_empty() {
            return Err(organize::INTERRUPTED.into());
        }
        // The last scan already finished; its thread ends on its own (never joined under
        // the state mutex, S4).
        self.scan = None;
        self.plan = None;
        let cancel = Arc::new(AtomicBool::new(false));
        *lock(&self.scan_switch) = Some(cancel.clone());
        let finished = Arc::new(AtomicBool::new(false));
        let detached = Arc::new(AtomicBool::new(false));
        let last = Arc::new(Mutex::new(Some(ScanProgress {
            session: self.session,
            auto,
            ..ScanProgress::phase("walking")
        })));
        let job = ScanJob {
            app: app.clone(),
            library: self.library.clone(),
            resort: self.resort.clone(),
            root: self.root.clone(),
            cancel: cancel.clone(),
            finished: finished.clone(),
            confirm_missing,
            thumbs: self.thumbs.clone(),
            lookups: self.lookups.clone(),
            reading_pending: self.reading_pending.clone(),
            indexing: self.indexing.clone(),
            index_target: self.index_target(),
        };
        let throttle = Throttle {
            app: app.clone(),
            session: self.session,
            auto,
            last_emit: Mutex::new((None, "", None)),
            detached: detached.clone(),
            last: last.clone(),
        };
        let handle = std::thread::Builder::new()
            .name("archivist-scan".into())
            .spawn(move || job.run(&throttle))
            .map_err(|e| format!("Couldn't start the scan ({e})."))?;
        self.scan = Some(ScanTask {
            cancel,
            finished,
            detached,
            last,
            handle: Some(handle),
        });
        Ok(())
    }

    /// Refuse while background work holds the library.
    pub fn idle(&self) -> Result<(), String> {
        if self.organizing() {
            return Err(ORGANIZING.into());
        }
        if self.scanning() {
            return Err(BUSY.into());
        }
        if self.looking_up() {
            return Err(lookups::LOOKING_UP.into());
        }
        Ok(())
    }

    /// Run a change through the library's write connection. Refused while a scan (or
    /// the analysis after it) or an Organize run is going on. Any change makes the
    /// last Organize preview out of date.
    pub fn write<T>(
        &mut self,
        f: impl FnOnce(&mut Library) -> Result<T, String>,
    ) -> Result<T, String> {
        self.idle()?;
        self.plan = None;
        f(&mut self.resort.take(&self.library))
    }

    /// [`OpenLibrary::write`] for a change that places items (`f` says whether it did):
    /// the suggestions follow in the background.
    pub fn place<R: Runtime, T>(
        &mut self,
        app: &AppHandle<R>,
        f: impl FnOnce(&mut Library) -> Result<(T, bool), String>,
    ) -> Result<T, String> {
        let (out, placed) = self.write(f)?;
        if placed {
            self.resort
                .schedule(app, self.session, &self.library, &self.reading_pending);
        }
        Ok(out)
    }

    /// Bring the suggestions up to date now if a placement still owes that.
    pub fn settle(&self) -> Result<(), String> {
        self.idle()?;
        self.resort
            .settle(&mut self.resort.take(&self.library))
            .map_err(items::db_err)
    }

    /// Add, locate or take out an additional folder (`f`), and use the new set from now on.
    pub fn change_folders<T>(
        &mut self,
        f: impl FnOnce(&mut Library) -> Result<T, String>,
    ) -> Result<T, String> {
        let (out, config, roots) = self.write(|lib| {
            let out = f(lib)?;
            Ok((out, lib.config().clone(), lib.roots().clone()))
        })?;
        self.config = config;
        self.roots = roots;
        Ok(out)
    }

    /// Read through the write connection (e.g. building a plan); refused while busy.
    pub fn with_library<T>(
        &self,
        f: impl FnOnce(&Library) -> Result<T, String>,
    ) -> Result<T, String> {
        self.idle()?;
        f(&self.resort.take(&self.library))
    }

    /// Start an Organize run: refused during a scan or another run.
    pub fn begin_filing(&mut self) -> Result<FilingRun, String> {
        if self.scanning() {
            return Err(SCANNING_ORGANIZE.into());
        }
        if self.looking_up() {
            return Err(lookups::LOOKING_UP.into());
        }
        if self.filing.running.swap(true, Ordering::AcqRel) {
            return Err(ORGANIZING.into());
        }
        self.filing.cancel.store(false, Ordering::Release);
        self.plan = None;
        Ok(FilingRun {
            library: self.library.clone(),
            resort: self.resort.clone(),
            flag: self.filing.clone(),
        })
    }
}

struct ScanJob<R: Runtime> {
    app: AppHandle<R>,
    library: Arc<Mutex<Library>>,
    resort: Arc<ResortTask>,
    root: PathBuf,
    cancel: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    confirm_missing: bool,
    thumbs: Arc<ThumbWorker>,
    lookups: Arc<LookupTask>,
    reading_pending: Arc<Mutex<Vec<ReadingOp>>>,
    indexing: Arc<IndexTask>,
    index_target: Target,
}

/// What a finished scan job hands back: the terminal event, the covers to render and
/// whether the allowed look-ups should be asked next (`[providers] auto`).
type ScanOutcome = (ScanProgress, Option<ThumbJob>, bool);

/// Rate-limits `scan://progress` events; phase (and step) changes always go out.
struct Throttle<R: Runtime> {
    app: AppHandle<R>,
    session: u64,
    auto: bool,
    last_emit: Mutex<(Option<Instant>, &'static str, Option<&'static str>)>,
    detached: Arc<AtomicBool>,
    last: Arc<Mutex<Option<ScanProgress>>>,
}

impl<R: Runtime> Throttle<R> {
    fn emit(&self, mut p: ScanProgress) {
        p.session = self.session;
        p.auto = self.auto;
        *lock(&self.last) = Some(p.clone());
        if !self.detached.load(Ordering::Acquire) {
            let _ = self.app.emit(SCAN_EVENT, p);
        }
    }

    /// Whether an update for `phase`/`step` should go out now.
    fn due(&self, phase: &'static str, step: Option<&'static str>) -> bool {
        let mut last = lock(&self.last_emit);
        let due = last.0.is_none_or(|t| t.elapsed() >= EMIT_EVERY);
        if !due && last.1 == phase && last.2 == step {
            return false;
        }
        *last = (Some(Instant::now()), phase, step);
        true
    }

    fn progress(&self, update: archivist_core::ScanProgress) {
        let (phase, step) = match update.phase {
            ScanPhase::Walking => ("walking", None),
            ScanPhase::Hashing => ("hashing", None),
            // Marking vanished files; analysis follows right after.
            ScanPhase::Finishing => ("analyzing", Some("finishing")),
        };
        if !self.due(phase, step) {
            return;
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
            step,
            ..ScanProgress::phase(phase)
        });
    }

    fn analysis(&self, update: AnalysisProgress) {
        let step = match update.phase {
            AnalysisPhase::Extracting => "extracting",
            AnalysisPhase::Grouping => "grouping",
            AnalysisPhase::Resolving => "resolving",
            AnalysisPhase::Writing => "writing",
        };
        if !self.due("analyzing", Some(step)) {
            return;
        }
        self.emit(ScanProgress {
            done: update.done,
            total: update.total,
            current_path: update.current_path,
            step: Some(step),
            ..ScanProgress::phase("analyzing")
        });
    }
}

impl<R: Runtime> ScanJob<R> {
    /// Scan, then analyze, holding the library for both. Returns the terminal event
    /// and, after a finished scan, the covers to render.
    fn work(&self, throttle: &Throttle<R>) -> Result<ScanOutcome, String> {
        while HOLD_SCANS.load(Ordering::Acquire) && !self.cancel.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(5));
        }
        if self.cancel.load(Ordering::Acquire) {
            return Ok((ScanProgress::phase("cancelled"), None, false));
        }
        let mut library = self.resort.take(&self.library);
        let before = library.catalog().stats().map(|s| s.items).unwrap_or(0);
        // A cancelled scan keeps what it committed: say how many items that made. No
        // covers, look-ups or indexing follow (the next scan catches up).
        let cancelled = |library: &Library| {
            let after = library.catalog().stats().map(|s| s.items).unwrap_or(before);
            Ok((
                ScanProgress {
                    new_items: after.saturating_sub(before),
                    ..ScanProgress::phase("cancelled")
                },
                None,
                false,
            ))
        };
        let sink = |p: archivist_core::ScanProgress| throttle.progress(p);
        let report = if self.confirm_missing {
            library.scan_confirm_missing(&sink, &self.cancel)
        } else {
            library.scan(&sink, &self.cancel)
        }
        .map_err(|e| match e {
            archivist_core::Error::OrganizePending { .. } => organize::INTERRUPTED.to_owned(),
            archivist_core::Error::InvalidJournal(detail) => organize::invalid_journal(&detail),
            e => format!("The scan stopped because of an error ({e})."),
        })?;
        if report.cancelled {
            return cancelled(&library);
        }
        throttle.emit(ScanProgress {
            step: Some("extracting"),
            ..ScanProgress::phase("analyzing")
        });
        let analysis = library
            .analyze(&|p: AnalysisProgress| throttle.analysis(p), &self.cancel)
            .map_err(|e| {
                format!("Your files were scanned, but Archivist couldn't sort them ({e}).")
            })?;
        if analysis.cancelled {
            return cancelled(&library);
        }
        let catalog = library.catalog();
        let after = catalog.stats().map_err(items::db_err)?.items;
        let needs_review = items::count(
            catalog,
            &ItemFilter {
                status: Some("proposed".into()),
                ..ItemFilter::default()
            },
        )?;
        let files = (report.added
            + report.renamed
            + report.changed
            + report.unchanged
            + report.duplicates
            + report.pending) as u64;
        if let Some(store) = self.app.try_state::<RecentStore>() {
            store.update(&self.root, None, Some(after));
        }
        // Listing the covers is quick; rendering them happens off the library lock.
        let thumbs = ThumbJob::collect(&library).ok();
        let auto = lookups::wants_auto(&self.app, lookups::Lib::of(&library));
        let done = ScanProgress {
            done: files,
            total: files,
            new_items: after.saturating_sub(before),
            needs_review,
            unreadable: report.errors.len() as u64,
            unreadable_paths: report
                .errors
                .iter()
                .take(ERROR_PATHS)
                .map(|(p, _)| p.clone())
                .collect(),
            // Files that changed since the scan were not read: not "unreadable", just
            // worth a rescan.
            details_unreadable: analysis
                .extract
                .errors
                .len()
                .saturating_sub(analysis.extract.changed) as u64,
            details_unreadable_paths: analysis
                .extract
                .errors
                .iter()
                .filter(|(_, reason)| reason != archivist_core::extract::CHANGED_SINCE_SCAN)
                .take(DETAIL_PATHS)
                .map(|(path, reason)| crate::dto::UnreadableFile {
                    path: path.clone(),
                    reason: reason.clone(),
                })
                .collect(),
            changed_since_scan: analysis.extract.changed as u64,
            vanished: report.vanished as u64,
            suspicious_vanish: report.suspicious_vanish,
            excluded: report.excluded as u64,
            skipped_empty: report.skipped_empty as u64,
            unavailable_folders: report.unavailable_folders.clone(),
            parked: report.parked.clone(),
            online_only: report.online_only as u64,
            online_only_paths: report.online_only_paths.clone(),
            ..ScanProgress::phase("done")
        };
        Ok((done, thumbs, auto))
    }

    fn run(self, throttle: &Throttle<R>) {
        throttle.emit(ScanProgress::phase("walking"));
        // A panic must still end the scan (S5), or the library stays "busy" forever.
        let result = catch_unwind(AssertUnwindSafe(|| self.work(throttle))).unwrap_or_else(|_| {
            Err("Something went wrong while scanning. Please try again.".into())
        });
        // Reading changes made while the scan held the library are written before it lets
        // go (S18), so lists read from the catalog show them.
        apply_pending(&self.reading_pending, lock(&self.library).catalog());
        let (event, thumbs, auto) = result.unwrap_or_else(|error| {
            let event = ScanProgress {
                error: Some(error),
                ..ScanProgress::phase("error")
            };
            (event, None, false)
        });
        // `[providers] auto`: ask the allowed look-ups about the undecided items. The run
        // is claimed before the scan counts as finished, so nothing slips in between.
        if auto && !throttle.detached.load(Ordering::Acquire) && self.lookups.claim() {
            let _ = lookups::spawn(
                &self.app,
                self.library.clone(),
                self.lookups.clone(),
                ProviderScope::Inbox,
                true,
            );
        }
        self.finished.store(true, Ordering::Release);
        let stopped = event.phase == "cancelled";
        throttle.emit(event);
        // Not for a library that was closed meanwhile (its worker is being stopped).
        if let Some(job) = thumbs.filter(|_| !throttle.detached.load(Ordering::Acquire)) {
            self.thumbs.start(&self.app, job);
        }
        // Search inside books catches up with what the scan found (§5.1); it waits
        // while look-ups started above run. Not for a closed library (detached), nor
        // after a cancel (stopping means stopping; the next scan triggers it).
        if !throttle.detached.load(Ordering::Acquire) && !stopped {
            self.indexing.trigger(&self.app, &self.index_target);
        }
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    crate::recent::same_root(a, b)
}

impl AppState {
    fn guard(&self) -> MutexGuard<'_, Option<OpenLibrary>> {
        lock(&self.open)
    }

    /// Run `f` on the open library, or fail with "No library is open". Keep `f` short:
    /// it holds the state mutex.
    pub fn with<T>(
        &self,
        f: impl FnOnce(&mut OpenLibrary) -> Result<T, String>,
    ) -> Result<T, String> {
        match self.guard().as_mut() {
            Some(open) => f(open),
            None => Err(NO_LIBRARY.into()),
        }
    }

    /// Info of the open library if it lives at `root`.
    pub fn open_at(&self, root: &Path) -> Option<LibraryInfo> {
        self.guard()
            .as_ref()
            .filter(|o| same_path(&o.root, root))
            .map(OpenLibrary::info)
    }

    /// Refuse to close or replace the library while an Organize run is going on.
    pub fn ensure_replaceable(&self) -> Result<(), String> {
        match self.guard().as_ref() {
            Some(open) if open.organizing() => Err(ORGANIZING.into()),
            _ => Ok(()),
        }
    }

    /// Make `new` the open library. The previous one is dropped after the state mutex
    /// is released (stopping its scan may take a moment).
    pub fn install(&self, new: OpenLibrary) -> LibraryInfo {
        let info = new.info();
        let old = {
            let mut guard = self.guard();
            // Its events stop now, not when it is dropped (which may take a while).
            if let Some(old) = guard.as_ref() {
                old.detach_events();
            }
            *lock(&self.scan_switch) = Some((new.session, new.scan_switch.clone()));
            guard.replace(new)
        };
        drop(old);
        info
    }

    /// Close the open library (stopping any scan), outside the state mutex.
    pub fn close(&self) -> Result<Option<PathBuf>, String> {
        self.ensure_replaceable()?;
        let old = {
            let mut guard = self.guard();
            if let Some(old) = guard.as_ref() {
                old.detach_events();
            }
            *lock(&self.scan_switch) = None;
            guard.take()
        };
        Ok(old.map(|o| o.root.clone()))
    }

    /// Take the open library out of the state to delete it: only the opening `session`
    /// names, only while nothing works on it (scan, Organize, look-ups refuse like other
    /// changes) and only when the core would allow it (`Library::check_delete`), so a
    /// refusal leaves the library open. Its events stop now; the caller stops it with
    /// [`OpenLibrary::into_library`] outside the state mutex.
    pub fn take_for_delete(&self, session: Option<u64>) -> Result<OpenLibrary, String> {
        let mut guard = self.guard();
        let open = guard.as_mut().ok_or_else(|| NO_LIBRARY.to_owned())?;
        open.check_session(session)?;
        open.with_library(|library| library.check_delete().map_err(delete_error))?;
        open.detach_events();
        guard.take().ok_or_else(|| NO_LIBRARY.to_owned())
    }

    /// Close the open library if it is opening `session` (even while organizing: another
    /// computer has it now, so nothing here can go on). Whether it was closed.
    pub fn close_session(&self, session: u64) -> bool {
        let old = {
            let mut guard = self.guard();
            if guard.as_ref().is_none_or(|o| o.session != session) {
                return false;
            }
            if let Some(old) = guard.as_ref() {
                old.detach_events();
            }
            *lock(&self.scan_switch) = None;
            guard.take()
        };
        drop(old);
        true
    }

    /// What an indexing pass of opening `session` waits for: `Some(None)` when nothing,
    /// `None` when the state is busy right now (ask again). Never blocks.
    pub fn index_hold(&self, session: u64) -> Option<Option<&'static str>> {
        let guard = try_lock(&self.open)?;
        Some(
            guard
                .as_ref()
                .filter(|o| o.session == session)
                .and_then(OpenLibrary::index_hold),
        )
    }

    /// Cancel the open library's scan (if it is the opening `session` names). Never
    /// takes the state mutex, so it answers at once even while a command holds it; the
    /// scan stops within about a second and then sends its `cancelled` event.
    pub fn cancel_scan(&self, session: Option<u64>) -> Result<(), String> {
        let switch = match &*lock(&self.scan_switch) {
            None => return Err(NO_LIBRARY.into()),
            Some((open, _)) if session.is_some_and(|s| s != *open) => return Err(SWITCHED.into()),
            Some((_, switch)) => switch.clone(),
        };
        if let Some(cancel) = &*lock(&switch) {
            cancel.store(true, Ordering::Release);
        }
        Ok(())
    }

    /// Run `f` on the open library if it is the opening `session` names (S13).
    pub fn with_session<T>(
        &self,
        session: Option<u64>,
        f: impl FnOnce(&mut OpenLibrary) -> Result<T, String>,
    ) -> Result<T, String> {
        self.with(|open| {
            open.check_session(session)?;
            f(open)
        })
    }

    /// On exit: stop the scan and any Organize run, waiting at most `timeout` so the
    /// process never lingers without a window.
    pub fn shutdown(&self, timeout: Duration) {
        // The timer starts now: a command holding the state mutex must not keep the
        // process alive without a window (S4).
        let deadline = Instant::now() + timeout;
        let taken = loop {
            if let Some(mut guard) = try_lock(&self.open) {
                *lock(&self.scan_switch) = None;
                break guard.take();
            }
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let Some(open) = taken else {
            return;
        };
        open.detach_events();
        open.cancel_scan();
        open.cancel_filing();
        let filing = open.filing.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            drop(open);
            // An Organize run stops after the current move; wait for it too.
            while filing.running.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = tx.send(());
        });
        let _ = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    }

    /// Remember a folder the user picked in a native dialog.
    pub fn allow(&self, path: PathBuf) {
        let mut picked = lock(&self.picked);
        if !picked.iter().any(|p| same_path(p, &path)) {
            picked.push(path);
        }
    }

    /// Whether the webview may name `path`: picked in a dialog this session.
    pub fn picked(&self, path: &Path) -> bool {
        lock(&self.picked).iter().any(|p| same_path(p, path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picked_paths() {
        let state = AppState::default();
        let p = PathBuf::from("/x/Lib");
        assert!(!state.picked(&p));
        state.allow(p.clone());
        state.allow(p.clone());
        assert!(state.picked(&p));
        assert_eq!(lock(&state.picked).len(), 1);
    }
}
