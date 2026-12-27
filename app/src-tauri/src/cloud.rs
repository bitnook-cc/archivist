//! Downloading online-only files and freeing up space (design §3, "Online-only files";
//! the platform side is `archivist_core::cloud`).
//!
//! A request runs on its own thread and never takes the library lock: it only waits for
//! the cloud app, like the thumbnail worker. One request at a time. Progress goes out as
//! `cloud://progress`; afterwards a rescan (as soon as the library is free) turns
//! downloaded placeholders into normal items and freed files into online-only ones,
//! which keep their item, place, tags and reading progress.

use crate::{
    dto::{CloudCurrent, CloudPlan, CloudProgress, CloudScope, ItemCloud},
    items,
    state::{lock, AppState, OpenLibrary},
};
use archivist_core::cloud::{
    self, CloudAction, CloudBackend, CloudFile, CloudOptions, CloudProvider, LocalState,
    SupportCache, SystemCloud,
};
use std::{
    collections::HashSet,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, Runtime};

type Res<T> = Result<T, String>;

pub const PROGRESS_EVENT: &str = "cloud://progress";
/// At most ~6 progress events per second (a finished file always goes out).
const EMIT_EVERY: Duration = Duration::from_millis(150);
/// How many titles a plan names, and how many paths a terminal event names.
const NAMES: usize = 5;
/// How long a finished request waits for the library to be free for its rescan.
const RESCAN_WAIT: Duration = Duration::from_secs(30 * 60);

pub const DOWNLOADING: &str =
    "Archivist is already downloading files. You can start another as soon as it's done, or stop it.";
pub const FREEING: &str =
    "Archivist is already freeing up space. You can start another request as soon as it's done.";

/// Tests: the cloud client and timing to use instead of the system's.
pub struct Override {
    pub backend: Arc<dyn CloudBackend>,
    pub options: CloudOptions,
}

fn backend<R: Runtime>(app: &AppHandle<R>) -> (Arc<dyn CloudBackend>, CloudOptions) {
    match app.try_state::<Override>() {
        Some(o) => (o.backend.clone(), o.options),
        None => (Arc::new(SystemCloud), CloudOptions::default()),
    }
}

/// The running request of a library, if any.
#[derive(Default)]
pub struct CloudTask {
    running: AtomicBool,
    cancel: AtomicBool,
    /// Set when the library is closed or replaced: no further events, no rescan.
    detached: AtomicBool,
    action: Mutex<Option<CloudAction>>,
    last: Mutex<Option<CloudProgress>>,
    /// The library opening its events belong to (S13).
    session: AtomicU64,
}

impl CloudTask {
    pub fn running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    /// The running request's latest progress.
    pub fn status(&self) -> Option<CloudProgress> {
        if !self.running() {
            return None;
        }
        lock(&self.last).clone()
    }

    /// The library is going away: stop quietly. A download in progress stops after the
    /// current piece and gives the cloud app that file back.
    pub fn detach(&self) {
        self.detached.store(true, Ordering::Release);
        self.cancel();
    }

    fn busy(&self) -> &'static str {
        match *lock(&self.action) {
            Some(CloudAction::FreeUp) => FREEING,
            _ => DOWNLOADING,
        }
    }
}

/// A request's files and what its confirmation says.
pub struct Planned {
    pub plan: CloudPlan,
    pub files: Vec<CloudFile>,
}

/// What `action` would do with the files of `scope`: only files it applies to (online-only
/// ones for a download, local ones in a folder that supports it for freeing up).
pub fn plan(
    open: &OpenLibrary,
    backend: &dyn CloudBackend,
    action: CloudAction,
    scope: &CloudScope,
) -> Res<Planned> {
    let rows = match scope {
        CloudScope::Items { uids } => open.read().cloud_files(Some(uids)),
        CloudScope::OnlineOnly => open.read().cloud_files(None),
    }
    .map_err(items::db_err)?;
    let mut support = SupportCache::new(backend);
    let mut files = Vec::new();
    let mut titles = Vec::new();
    let mut unsupported = 0;
    let mut use_finder = false;
    for row in rows {
        // A folder that isn't set up on this computer has nothing to download or free up.
        let Ok(path) = open.roots.abs(&row.disk_path) else {
            continue;
        };
        let state = backend.state(&path);
        let can = support.get(&path);
        let wanted = match action {
            CloudAction::Download => state == LocalState::OnlineOnly,
            CloudAction::FreeUp => state == LocalState::Local,
        };
        if !wanted {
            continue;
        }
        let ok = match action {
            CloudAction::Download => can.download,
            CloudAction::FreeUp => can.free_up,
        };
        if !ok {
            if can.provider != CloudProvider::None || action == CloudAction::Download {
                unsupported += 1;
            }
            use_finder |=
                action == CloudAction::FreeUp && can.provider == CloudProvider::FileProvider;
            continue;
        }
        if !titles
            .iter()
            .any(|(uid, _): &(String, String)| *uid == row.item_uid)
        {
            titles.push((row.item_uid.clone(), row.item_title.clone()));
        }
        files.push(CloudFile {
            item_uid: row.item_uid,
            rel: row.path,
            path,
            size: row.size,
        });
    }
    let in_use: Vec<String> = match action {
        CloudAction::Download => Vec::new(),
        CloudAction::FreeUp => titles
            .iter()
            .filter(|(uid, _)| {
                open.books.is_open(uid)
                    || open.reading_status(uid) == archivist_core::catalog::reading::READING
            })
            .map(|(_, title)| title.clone())
            .collect(),
    };
    let plan = CloudPlan {
        action,
        files: files.len() as u64,
        bytes: cloud::total_bytes(&files),
        items: titles.len() as u64,
        free_bytes: match action {
            CloudAction::Download => cloud::free_space(&open.root).ok(),
            CloudAction::FreeUp => None,
        },
        in_use_count: in_use.len() as u64,
        in_use: in_use.into_iter().take(NAMES).collect(),
        unsupported,
        use_finder,
    };
    Ok(Planned { plan, files })
}

/// Details: what can be done with one item's files.
pub fn item_cloud<R: Runtime>(app: &AppHandle<R>, open: &OpenLibrary, uid: &str) -> ItemCloud {
    let (backend, _) = backend(app);
    let scope = CloudScope::Items {
        uids: vec![uid.to_owned()],
    };
    let of = |action| plan(open, &*backend, action, &scope).ok().map(|p| p.plan);
    let download = of(CloudAction::Download);
    let free_up = of(CloudAction::FreeUp);
    let bytes = |p: &Option<CloudPlan>| p.as_ref().filter(|p| p.files > 0).map(|p| p.bytes);
    ItemCloud {
        download: bytes(&download),
        free_up: bytes(&free_up),
        use_finder: free_up.is_some_and(|p| p.files == 0 && p.use_finder),
    }
}

/// `cloud_plan`.
pub fn plan_for<R: Runtime>(
    app: &AppHandle<R>,
    open: &OpenLibrary,
    action: CloudAction,
    scope: &CloudScope,
) -> Res<CloudPlan> {
    let (backend, _) = backend(app);
    plan(open, &*backend, action, scope).map(|p| p.plan)
}

/// `cloud_start`: run the request in the background.
pub fn start<R: Runtime>(
    app: &AppHandle<R>,
    open: &OpenLibrary,
    action: CloudAction,
    scope: &CloudScope,
) -> Res<()> {
    let task = open.cloud.clone();
    if task.running() {
        return Err(task.busy().into());
    }
    let (backend, options) = backend(app);
    let planned = plan(open, &*backend, action, scope)?;
    if planned.files.is_empty() {
        return Err(match action {
            CloudAction::Download => "These files are already on this computer.".into(),
            CloudAction::FreeUp => "There's nothing here to free up.".into(),
        });
    }
    if task.running.swap(true, Ordering::AcqRel) {
        return Err(task.busy().into());
    }
    task.cancel.store(false, Ordering::Release);
    *lock(&task.action) = Some(action);
    let files = planned.files;
    task.session.store(open.session, Ordering::Release);
    let mut first = progress_of(action, "running", &files, &start_progress(&files));
    first.session = open.session;
    *lock(&task.last) = Some(first.clone());
    let app = app.clone();
    let worker = task.clone();
    std::thread::Builder::new()
        .name("archivist-cloud".into())
        .spawn(move || run(&app, &worker, &*backend, options, action, &files, first))
        .map(drop)
        .map_err(|e| {
            task.running.store(false, Ordering::Release);
            format!("Couldn't start ({e}).")
        })
}

fn start_progress(files: &[CloudFile]) -> cloud::CloudProgress {
    cloud::CloudProgress {
        files_total: files.len() as u64,
        bytes_total: cloud::total_bytes(files),
        done: vec![false; files.len()],
        ..Default::default()
    }
}

/// The event for core progress `p` over `files`.
fn progress_of(
    action: CloudAction,
    phase: &'static str,
    files: &[CloudFile],
    p: &cloud::CloudProgress,
) -> CloudProgress {
    let mut seen = HashSet::new();
    let waiting = files
        .iter()
        .zip(&p.done)
        .filter(|(_, done)| !**done)
        .filter(|(f, _)| seen.insert(f.item_uid.as_str()))
        .map(|(f, _)| f.item_uid.clone())
        .collect();
    CloudProgress {
        session: 0, // set by `emit`
        action,
        phase,
        files_total: p.files_total,
        files_done: p.files_done,
        bytes_total: p.bytes_total,
        bytes_done: p.bytes_done,
        waiting,
        current: p.current.map(|(i, n)| CloudCurrent {
            uid: files[i].item_uid.clone(),
            fraction: if files[i].size == 0 {
                0.0
            } else {
                (n as f64 / files[i].size as f64).clamp(0.0, 1.0)
            },
        }),
        failed: 0,
        failed_paths: Vec::new(),
        not_finished: 0,
        error: None,
    }
}

fn emit<R: Runtime>(app: &AppHandle<R>, task: &CloudTask, mut p: CloudProgress) {
    p.session = task.session.load(Ordering::Acquire);
    let terminal = p.phase != "running";
    *lock(&task.last) = (!terminal).then(|| p.clone());
    if !task.detached.load(Ordering::Acquire) {
        let _ = app.emit(PROGRESS_EVENT, p);
    }
}

fn run<R: Runtime>(
    app: &AppHandle<R>,
    task: &Arc<CloudTask>,
    backend: &dyn CloudBackend,
    options: CloudOptions,
    action: CloudAction,
    files: &[CloudFile],
    first: CloudProgress,
) {
    emit(app, task, first);
    let last_emit = Mutex::new((Instant::now(), 0u64));
    let sink = |p: &cloud::CloudProgress| {
        {
            let mut last = lock(&last_emit);
            if last.1 == p.files_done && last.0.elapsed() < EMIT_EVERY {
                return;
            }
            *last = (Instant::now(), p.files_done);
        }
        emit(app, task, progress_of(action, "running", files, p));
    };
    let outcome = catch_unwind(AssertUnwindSafe(|| match action {
        CloudAction::Download => cloud::download(backend, files, &sink, &task.cancel, options),
        CloudAction::FreeUp => cloud::free_up(backend, files, &sink, &task.cancel, options),
    }));
    let event = match &outcome {
        Ok(report) => {
            let done: HashSet<&str> = report.done.iter().map(String::as_str).collect();
            let mut end = start_progress(files);
            for (i, f) in files.iter().enumerate() {
                if done.contains(f.rel.as_str()) {
                    end.done[i] = true;
                    end.files_done += 1;
                    end.bytes_done += f.size;
                }
            }
            CloudProgress {
                failed: report.failed.len() as u64,
                failed_paths: report
                    .failed
                    .iter()
                    .take(NAMES)
                    .map(|(p, _)| p.clone())
                    .collect(),
                not_finished: report.not_finished.len() as u64,
                ..progress_of(
                    action,
                    if report.cancelled {
                        "cancelled"
                    } else {
                        "done"
                    },
                    files,
                    &end,
                )
            }
        }
        Err(_) => CloudProgress {
            error: Some("Something went wrong. Please try again.".into()),
            ..progress_of(action, "error", files, &start_progress(files))
        },
    };
    task.running.store(false, Ordering::Release);
    emit(app, task, event);
    // Whatever changed on disk shows after a rescan (a download stopped halfway gave its
    // file back, so a stop with nothing finished changes nothing).
    if let Ok(report) = outcome {
        if !report.done.is_empty() || !report.not_finished.is_empty() {
            rescan_when_idle(app, task);
        }
    }
}

/// Start a scan of the library as soon as nothing else holds it (a running scan,
/// Organize or look-up finishes first). Gives up when the library was closed.
fn rescan_when_idle<R: Runtime>(app: &AppHandle<R>, task: &Arc<CloudTask>) {
    let start = Instant::now();
    while start.elapsed() < RESCAN_WAIT {
        if task.detached.load(Ordering::Acquire) {
            return;
        }
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };
        let started = state.with(|open| {
            if !Arc::ptr_eq(&open.cloud, task) {
                return Ok(true); // another library now
            }
            if open.idle().is_err() || !open.pending().is_empty() {
                return Ok(false);
            }
            open.start_scan(app, false).map(|()| true)
        });
        if !matches!(started, Ok(false)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}
