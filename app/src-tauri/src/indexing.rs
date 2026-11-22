//! Search inside books in the app (`docs/indexing.md` §2.1, §5.2): the shell only
//! **schedules** the core's indexing worker (`archivist_core::index::Worker`).
//!
//! - One [`IndexTask`] per library opening (S13). A pass runs on its own thread at
//!   background priority (`archivist_core::priority`), with a [`ReadOnlyLibrary`] of its
//!   own and the index lock: it never holds the library or the app's state mutex while
//!   it works.
//! - Triggers (§5.1): the end of every scan (which follows each opening), turning the
//!   switch on, opening a library whose first scan is held back, "Delete unused text
//!   now". A trigger while a pass runs asks for one more pass afterwards. Version
//!   changes are picked up by the pass itself (it reconciles with the catalog). There is
//!   no resume-from-sleep hook in the app; the next scan or opening catches up.
//! - Pausing: the user's Pause, and while a scan, Organize or a look-up runs in the app
//!   (courtesy, §5.2). The worker waits between documents (in its progress callback).
//! - Stopping: closing or switching the library, a takeover and installing an update all
//!   drop the `OpenLibrary`, which stops and joins the pass ([`IndexTask::stop`]); its
//!   events stop at once ([`IndexTask::detach`]). Events carry the session number.
//! - Another process holding the index lock (`archivist index`): the pass waits quietly
//!   and tries again (`phase: "waiting"`).
//! - Without a PDF renderer PDFs stay queued (never recorded as failed).

use crate::state::{lock, AppState};
use archivist_core::{
    index::{self, manage, IndexPhase, IndexProgress, IndexSink, Switch, TextIndex, Worker},
    Error, ReadOnlyLibrary,
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, Runtime};

pub const PROGRESS_EVENT: &str = "index://progress";
/// Progress goes out at most this often (phase changes always).
const EMIT_EVERY: Duration = Duration::from_millis(250);
/// How often a waiting pass looks again (paused, busy app).
const TICK: Duration = Duration::from_millis(100);
/// How long a pass waits before trying again when another process indexes.
const BUSY_RETRY: Duration = Duration::from_secs(30);
/// How long closing a library waits for its pass to stop.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// Payload of [`PROGRESS_EVENT`] and `index_status`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexEvent {
    pub session: u64,
    /// `checking` (comparing with the catalog), `reading`, `paused`, `waiting` (another
    /// Archivist indexes this library), `done`, `error`.
    pub phase: String,
    /// Pages with text for content still in the library, and that plus the estimated
    /// pages of what waits ("1,240 of 14,800 pages").
    pub pages_done: u64,
    pub pages_total: u64,
    /// Files read in this pass, and to read.
    pub files_done: u64,
    pub files_total: u64,
    /// The user paused it.
    pub paused: bool,
    /// What it waits for in the app: `scan`, `organize` or `lookups`.
    pub held_by: Option<String>,
    /// `done`: files still waiting (online-only, changed, no renderer).
    pub waiting: u64,
    /// `done`: the PDF helper is missing, so PDFs wait.
    pub no_renderer: bool,
    pub error: Option<String>,
}

#[derive(Default)]
struct Control {
    /// Stop the current pass (switch off, delete, close).
    cancel: AtomicBool,
    /// The library was closed or replaced: no events, no new pass.
    detached: AtomicBool,
    paused: AtomicBool,
    /// A trigger came while a pass ran: run again afterwards.
    again: AtomicBool,
    running: AtomicBool,
    last: Mutex<Option<IndexEvent>>,
}

/// The indexing of one library opening.
#[derive(Default)]
pub struct IndexTask {
    control: Arc<Control>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

/// What a pass needs to know about its library.
#[derive(Clone)]
pub struct Target {
    pub root: PathBuf,
    pub id: String,
    pub session: u64,
}

impl IndexTask {
    /// Run a pass (if indexing is on for the library on this computer). A no-op after
    /// [`IndexTask::detach`]; while a pass runs, one more follows it.
    pub fn trigger<R: Runtime>(&self, app: &AppHandle<R>, target: &Target) {
        let c = &self.control;
        if c.detached.load(Ordering::Acquire) {
            return;
        }
        if !index::switch(&target.id, &target.root).enabled {
            return;
        }
        let mut handle = lock(&self.handle);
        if c.running.load(Ordering::Acquire) {
            c.again.store(true, Ordering::Release);
            return;
        }
        // The last pass has ended (or is just returning): never wait for it here.
        if let Some(old) = handle.take() {
            if old.is_finished() {
                let _ = old.join();
            }
        }
        c.cancel.store(false, Ordering::Release);
        c.again.store(false, Ordering::Release);
        c.running.store(true, Ordering::Release);
        let (app, target, control) = (app.clone(), target.clone(), c.clone());
        let spawned = std::thread::Builder::new()
            .name("archivist-index".into())
            .spawn(move || run(&app, &target, &control));
        match spawned {
            Ok(h) => *handle = Some(h),
            Err(e) => {
                c.running.store(false, Ordering::Release);
                eprintln!("archivist: could not start indexing ({e})");
            }
        }
    }

    /// Pause or resume (the user's choice; it waits between documents).
    pub fn set_paused(&self, paused: bool) {
        self.control.paused.store(paused, Ordering::Release);
    }

    pub fn paused(&self) -> bool {
        self.control.paused.load(Ordering::Acquire)
    }

    pub fn running(&self) -> bool {
        self.control.running.load(Ordering::Acquire)
    }

    /// The last event, for a webview that starts listening late.
    pub fn last(&self) -> Option<IndexEvent> {
        lock(&self.control.last).clone()
    }

    /// Stop the current pass and wait (at most `wait`) until it let go of the index.
    /// The task stays usable: a later trigger starts a new pass.
    pub fn cancel_and_wait(&self, wait: Duration) -> bool {
        self.control.cancel.store(true, Ordering::Release);
        self.control.again.store(false, Ordering::Release);
        let deadline = Instant::now() + wait;
        while self.running() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        !self.running()
    }

    /// No more events or passes (the library is being closed or replaced). Quick.
    pub fn detach(&self) {
        self.control.detached.store(true, Ordering::Release);
        self.control.cancel.store(true, Ordering::Release);
    }

    /// Detach, then wait (bounded) for the pass's thread to end.
    pub fn stop(&self) {
        self.detach();
        let handle = lock(&self.handle).take();
        if let Some(handle) = handle {
            let deadline = Instant::now() + STOP_WAIT;
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
    }
}

struct Events<'a, R: Runtime> {
    app: &'a AppHandle<R>,
    control: &'a Control,
    session: u64,
    at: Mutex<Option<(Instant, String)>>,
}

impl<R: Runtime> Events<'_, R> {
    fn emit(&self, mut event: IndexEvent, force: bool) {
        event.session = self.session;
        event.paused = self.control.paused.load(Ordering::Acquire);
        {
            let mut at = lock(&self.at);
            let due = force
                || at
                    .as_ref()
                    .is_none_or(|(t, phase)| *phase != event.phase || t.elapsed() >= EMIT_EVERY);
            if !due {
                *lock(&self.control.last) = Some(event);
                return;
            }
            *at = Some((Instant::now(), event.phase.clone()));
        }
        *lock(&self.control.last) = Some(event.clone());
        if !self.control.detached.load(Ordering::Acquire) {
            let _ = self.app.emit(PROGRESS_EVENT, event);
        }
    }

    fn stopped(&self) -> bool {
        self.control.cancel.load(Ordering::Acquire) || self.control.detached.load(Ordering::Acquire)
    }

    /// Wait while the user paused or the app is busy; false when the pass should stop.
    fn wait_while_held(&self, base: &IndexEvent) -> bool {
        let mut shown: Option<(bool, Option<&'static str>)> = None;
        loop {
            if self.stopped() {
                return false;
            }
            let held = self
                .app
                .state::<AppState>()
                .index_hold(self.session)
                .unwrap_or(None);
            let paused = self.control.paused.load(Ordering::Acquire);
            if !paused && held.is_none() {
                if shown.is_some() {
                    self.emit(base.clone(), true);
                }
                return true;
            }
            if shown != Some((paused, held)) {
                shown = Some((paused, held));
                self.emit(
                    IndexEvent {
                        phase: "paused".into(),
                        held_by: held.map(str::to_owned),
                        ..base.clone()
                    },
                    true,
                );
            }
            std::thread::sleep(TICK);
        }
    }
}

/// The worker's progress, forwarded as events; pausing happens here, between documents.
struct Sink<'a, R: Runtime> {
    out: &'a Events<'a, R>,
    /// The library's folder (a read-only handle is not `Sync`; one is opened when
    /// needed).
    root: &'a Path,
    /// Pages stored and the total, from the queue as the reconcile left it.
    base: Mutex<Option<manage::Coverage>>,
}

impl<R: Runtime> IndexSink for Sink<'_, R> {
    fn progress(&self, update: IndexProgress) {
        let mut base = lock(&self.base);
        if update.phase == IndexPhase::Reading && base.is_none() {
            *base = ReadOnlyLibrary::open(self.root)
                .and_then(|l| manage::coverage(&l))
                .ok()
                .or(Some(manage::Coverage::default()));
        }
        let coverage = base.unwrap_or_default();
        drop(base);
        let done = coverage.pages_done + update.pages;
        let event = IndexEvent {
            phase: match update.phase {
                IndexPhase::Reconciling => "checking",
                IndexPhase::Reading => "reading",
                IndexPhase::Done => "reading",
            }
            .into(),
            pages_done: done,
            pages_total: coverage.pages_total.max(done),
            files_done: update.done,
            files_total: update.total,
            ..IndexEvent::default()
        };
        if update.phase == IndexPhase::Reading {
            // Before each document: wait while paused or the app is busy.
            if !self.out.wait_while_held(&event) {
                return;
            }
        }
        self.out.emit(event, false);
    }
}

/// The pass thread: passes until no trigger asks for another.
fn run<R: Runtime>(app: &AppHandle<R>, target: &Target, control: &Control) {
    archivist_core::priority::lower_this_thread();
    let out = Events {
        app,
        control,
        session: target.session,
        at: Mutex::new(None),
    };
    loop {
        control.again.store(false, Ordering::Release);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pass(&out, target)))
            .unwrap_or_else(|_| Err("Something went wrong while reading the text.".into()));
        if let Err(error) = result {
            out.emit(
                IndexEvent {
                    phase: "error".into(),
                    error: Some(error),
                    ..IndexEvent::default()
                },
                true,
            );
        }
        if out.stopped() || !control.again.load(Ordering::Acquire) {
            break;
        }
    }
    control.running.store(false, Ordering::Release);
}

/// One pass. `Ok` also when cancelled or switched off.
fn pass<R: Runtime>(out: &Events<'_, R>, target: &Target) -> Result<(), String> {
    if out.stopped() || !index::switch(&target.id, &target.root).enabled {
        return Ok(());
    }
    let library = ReadOnlyLibrary::open(&target.root)
        .map_err(|e| format!("The library couldn't be read ({e})."))?;
    let _ = manage::touch(library.id(), library.root());
    let checking = IndexEvent {
        phase: "checking".into(),
        ..IndexEvent::default()
    };
    if !out.wait_while_held(&checking) {
        return Ok(());
    }
    // The index lock: another Archivist (the CLI) may hold it; wait quietly.
    let mut writer = loop {
        match TextIndex::open_writer(&library) {
            Ok(writer) => break writer,
            Err(Error::IndexBusy(_)) => {
                out.emit(
                    IndexEvent {
                        phase: "waiting".into(),
                        ..IndexEvent::default()
                    },
                    true,
                );
                let until = Instant::now() + BUSY_RETRY;
                while Instant::now() < until {
                    if out.stopped() {
                        return Ok(());
                    }
                    std::thread::sleep(TICK);
                }
            }
            Err(e) => return Err(format!("The search index couldn't be opened ({e}).")),
        }
    };
    let renderer = crate::thumbs::renderer();
    let sink = Sink {
        out,
        root: &target.root,
        base: Mutex::new(None),
    };
    let started = Instant::now();
    let cancel = &out.control.cancel;
    let report = Worker::new(&library, &mut writer, renderer.as_ref())
        .run(&sink, cancel)
        .map_err(|e| format!("Reading the text stopped because of an error ({e})."))?;
    let _ = manage::record_speed(&writer, report.pages, started.elapsed());
    drop(writer);
    if report.cancelled || out.stopped() {
        return Ok(());
    }
    let coverage = manage::coverage(&library).unwrap_or_default();
    out.emit(
        IndexEvent {
            phase: "done".into(),
            pages_done: coverage.pages_done,
            pages_total: coverage.pages_total.max(coverage.pages_done),
            files_done: report.indexed,
            files_total: report.indexed,
            waiting: report.queued,
            no_renderer: report.waiting_for_renderer > 0,
            ..IndexEvent::default()
        },
        true,
    );
    Ok(())
}

// ---- Commands -------------------------------------------------------------------------

type CmdResult<T> = Result<T, String>;

/// Settings › Search inside files, for the open library.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexOverview {
    pub enabled: bool,
    /// The one-time prompt should be shown now.
    pub prompt: bool,
    pub prompt_dismissed: bool,
    /// An index exists on this computer.
    pub exists: bool,
    /// This library is a copy of the one at this folder; it has its own index.
    pub copy_of: Option<String>,
    pub estimate: EstimateOut,
    pub pages_done: u64,
    pub pages_total: u64,
    /// Files waiting to be read.
    pub files_waiting: u64,
    /// PDFs and EPUBs only online, waiting until they are on this computer.
    pub online_only_waiting: u64,
    /// Indexed books that look scanned.
    pub looks_scanned: u64,
    /// Space this library's index takes.
    pub bytes: u64,
    /// Space all search indexes on this computer take.
    pub total_bytes: u64,
    /// No PDF helper: PDFs wait.
    pub no_renderer: bool,
    pub paused: bool,
    pub progress: Option<IndexEvent>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EstimateOut {
    pub files: u64,
    pub pages: u64,
    pub bytes: u64,
    pub minutes: u64,
    pub measured: bool,
}

/// One search index on this computer.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexEntryOut {
    pub folder: String,
    pub name: Option<String>,
    pub root: Option<String>,
    pub root_exists: bool,
    pub enabled: bool,
    pub bytes: u64,
    /// ISO 8601, UTC.
    pub last_opened: Option<String>,
    /// It belongs to the open library.
    pub current: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexesOut {
    pub total_bytes: u64,
    pub indexes: Vec<IndexEntryOut>,
}

/// What deleting did.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletedOut {
    pub deleted: u64,
    pub bytes: u64,
    /// Some were in use and stayed.
    pub busy: u64,
}

pub const BUSY_INDEX: &str =
    "The search index is in use right now (another Archivist window or the command line is reading it). Please try again in a moment.";

fn index_err(e: Error) -> String {
    match e {
        Error::IndexBusy(_) => BUSY_INDEX.into(),
        e => format!("The search index couldn't be changed ({e})."),
    }
}

/// The open library's root, id, session and indexing task (state mutex held briefly).
fn current(state: &AppState, session: Option<u64>) -> CmdResult<(Target, Arc<IndexTask>, String)> {
    state.with_session(session, |open| {
        Ok((
            Target {
                root: open.root.clone(),
                id: open.config.id.clone(),
                session: open.session,
            },
            open.indexing(),
            open.config.kind.clone(),
        ))
    })
}

fn overview_of(target: &Target, task: &IndexTask) -> CmdResult<IndexOverview> {
    let library = ReadOnlyLibrary::open(&target.root)
        .map_err(|e| format!("The library couldn't be read ({e})."))?;
    let o =
        manage::overview(&library).map_err(|e| format!("Couldn't read the search index ({e})."))?;
    let total = manage::Indexes::user()
        .map(|i| i.total_bytes())
        .unwrap_or(0);
    Ok(IndexOverview {
        enabled: o.status.enabled,
        prompt: o.prompt,
        prompt_dismissed: o.prompt_dismissed,
        exists: o.status.exists,
        copy_of: o.status.copy_of,
        estimate: EstimateOut {
            files: o.estimate.files,
            pages: o.estimate.pages,
            bytes: o.estimate.bytes,
            minutes: o.estimate.minutes,
            measured: o.estimate.measured,
        },
        pages_done: o.coverage.pages_done,
        pages_total: o.coverage.pages_total.max(o.coverage.pages_done),
        files_waiting: o.coverage.files_waiting,
        online_only_waiting: o.estimate.online_only,
        looks_scanned: o.looks_scanned,
        bytes: o.status.bytes,
        total_bytes: total,
        no_renderer: crate::thumbs::renderer().is_none(),
        paused: task.paused(),
        progress: task.last().filter(|_| task.running()),
    })
}

#[tauri::command(async)]
pub fn index_overview(
    state: tauri::State<'_, AppState>,
    session: Option<u64>,
) -> CmdResult<IndexOverview> {
    let (target, task, _) = current(&state, session)?;
    overview_of(&target, &task)
}

/// Turn indexing on (and start a pass) or off for the open library on this computer.
/// Off with `delete`: also delete its index (§2.1, Keep or Delete).
#[tauri::command(async)]
pub fn index_set_enabled<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppState>,
    session: Option<u64>,
    on: bool,
    delete: Option<bool>,
) -> CmdResult<IndexOverview> {
    let (target, task, _) = current(&state, session)?;
    if on {
        index::set_switch(
            &target.id,
            &target.root,
            Switch {
                enabled: true,
                prompt_dismissed: true,
            },
        )
        .map_err(index_err)?;
        task.set_paused(false);
        task.trigger(&app, &target);
    } else {
        task.cancel_and_wait(STOP_WAIT);
        manage::turn_off(&target.id, &target.root, delete.unwrap_or(false)).map_err(index_err)?;
    }
    overview_of(&target, &task)
}

/// "Not now" (or answered): the one-time prompt does not come back for this library
/// on this computer.
#[tauri::command(async)]
pub fn index_dismiss_prompt(
    state: tauri::State<'_, AppState>,
    session: Option<u64>,
) -> CmdResult<()> {
    let (target, _, _) = current(&state, session)?;
    manage::dismiss_prompt(&target.id, &target.root).map_err(index_err)
}

/// Pause or resume indexing of the open library.
#[tauri::command(async)]
pub fn index_pause(
    state: tauri::State<'_, AppState>,
    session: Option<u64>,
    paused: bool,
) -> CmdResult<()> {
    let (_, task, _) = current(&state, session)?;
    task.set_paused(paused);
    Ok(())
}

/// The running pass's latest progress, or null.
#[tauri::command(async)]
pub fn index_status(state: tauri::State<'_, AppState>) -> Option<IndexEvent> {
    let (_, task, _) = current(&state, None).ok()?;
    task.last().filter(|_| task.running())
}

/// "Delete unused text now" (§4.6): the text of files no longer in the library goes at
/// once. Indexing pauses for it and goes on afterwards. Returns how many files.
#[tauri::command(async)]
pub fn index_purge_unused<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppState>,
    session: Option<u64>,
) -> CmdResult<u64> {
    let (target, task, _) = current(&state, session)?;
    let was_running = task.running();
    task.cancel_and_wait(STOP_WAIT);
    let library = ReadOnlyLibrary::open(&target.root)
        .map_err(|e| format!("The library couldn't be read ({e})."))?;
    let purged = manage::purge_unused(&library).map_err(index_err);
    if was_running {
        task.trigger(&app, &target);
    }
    purged
}

fn iso(secs: i64) -> String {
    archivist_core::iso_utc(secs)
}

/// Every search index on this computer, with the space they take.
#[tauri::command(async)]
pub fn indexes_list(state: tauri::State<'_, AppState>) -> CmdResult<IndexesOut> {
    let indexes = manage::Indexes::user().map_err(index_err)?;
    let open = current(&state, None)
        .ok()
        .and_then(|(t, _, _)| manage::folder_of(&t.id, &t.root).ok().map(|f| f.path));
    Ok(IndexesOut {
        total_bytes: indexes.total_bytes(),
        indexes: indexes
            .list()
            .into_iter()
            .map(|e| IndexEntryOut {
                current: open.as_deref() == Some(e.path.as_path()),
                folder: e.folder,
                name: e.name,
                root: e.root,
                root_exists: e.root_exists,
                enabled: e.enabled,
                bytes: e.bytes,
                last_opened: e.last_opened.map(iso),
            })
            .collect(),
    })
}

/// Delete one search index (`folder`, from `indexes_list`) or all of them; indexing is
/// turned off for their libraries. The open library's pass stops first.
#[tauri::command(async)]
pub fn indexes_delete(
    state: tauri::State<'_, AppState>,
    folder: Option<String>,
) -> CmdResult<DeletedOut> {
    let indexes = manage::Indexes::user().map_err(index_err)?;
    if let Ok((target, task, _)) = current(&state, None) {
        let open = manage::folder_of(&target.id, &target.root).ok();
        let open_name = open
            .as_ref()
            .and_then(|f| f.path.file_name())
            .map(|n| n.to_string_lossy().into_owned());
        if folder.is_none() || folder == open_name {
            task.cancel_and_wait(STOP_WAIT);
        }
    }
    match folder {
        Some(folder) => {
            let bytes = indexes.delete(&folder).map_err(index_err)?;
            Ok(DeletedOut {
                deleted: 1,
                bytes,
                busy: 0,
            })
        }
        None => {
            let report = indexes.delete_all();
            Ok(DeletedOut {
                deleted: report.deleted,
                bytes: report.bytes,
                busy: report.busy.len() as u64,
            })
        }
    }
}

/// Only libraries on the recent list (S9): the webview never names other folders.
fn recent_root<R: Runtime>(app: &AppHandle<R>, root: &Path) -> CmdResult<()> {
    if app.state::<crate::recent::RecentStore>().contains(root) {
        Ok(())
    } else {
        Err("Please choose the library again.".into())
    }
}

/// The search index of the library at `root` on the recent list, if this computer has
/// one (Welcome: forgetting a library offers to delete it).
#[tauri::command(async)]
pub fn index_for_root<R: Runtime>(
    app: AppHandle<R>,
    root: PathBuf,
) -> CmdResult<Option<IndexEntryOut>> {
    recent_root(&app, &root)?;
    let indexes = manage::Indexes::user().map_err(index_err)?;
    Ok(
        manage::entry_for_root(&indexes, &root).map(|e| IndexEntryOut {
            current: false,
            folder: e.folder,
            name: e.name,
            root: e.root,
            root_exists: e.root_exists,
            enabled: e.enabled,
            bytes: e.bytes,
            last_opened: e.last_opened.map(iso),
        }),
    )
}

/// Delete the search index of the library at `root` on the recent list (before it is
/// forgotten). Refused for the open library (Settings does that).
#[tauri::command(async)]
pub fn index_delete_for_root<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppState>,
    root: PathBuf,
) -> CmdResult<u64> {
    recent_root(&app, &root)?;
    if state.open_at(&root).is_some() {
        return Err(
            "This library is open. Turn search inside files off in its settings instead.".into(),
        );
    }
    let indexes = manage::Indexes::user().map_err(index_err)?;
    match manage::entry_for_root(&indexes, &root) {
        Some(entry) => indexes.delete(&entry.folder).map_err(index_err),
        None => Ok(0),
    }
}

/// At start-up, on another thread: delete the indexes of libraries not opened for 90
/// days (§4.6). Nothing is open yet, so nothing is in use by this app.
pub fn forget_old_indexes() {
    let _ = std::thread::Builder::new()
        .name("archivist-index-cleanup".into())
        .spawn(|| {
            archivist_core::priority::lower_this_thread();
            if let Ok(indexes) = manage::Indexes::user() {
                for e in indexes.delete_unused(manage::UNUSED_AFTER, None) {
                    eprintln!(
                        "archivist: deleted the search index of {} (not opened for 90 days)",
                        e.name.as_deref().unwrap_or(&e.folder)
                    );
                }
            }
        });
}
