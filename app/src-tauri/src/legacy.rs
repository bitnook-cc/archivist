//! Bringing a Library Desk (prototype) library into Archivist (design §11).
//!
//! A folder with Library Desk's `library.sqlite3` and no `.archivist/` is offered for
//! import when the user opens it (`OpenOutcome::Legacy`) or picks it for a new library
//! (`legacy_detect`). `library_import` runs `archivist_core::import::run` with
//! `import://progress` events and then opens the new library. Library Desk's own file
//! is only read, never changed; a failed or cancelled import leaves the folder as it was.

use crate::dto::{ImportProgress, LegacyLibrary};
use archivist_core::import::{self, ImportPhase, LegacyInfo};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Runtime};

pub const IMPORT_EVENT: &str = "import://progress";
const EMIT_EVERY: Duration = Duration::from_millis(100);

pub const NOT_LEGACY: &str = "This folder wasn't organized with Library Desk.";
pub const RUNNING: &str = "A Library Desk library is being brought in already.";

/// The running import, if any (one at a time).
#[derive(Default)]
pub struct ImportState {
    running: AtomicBool,
    pub cancel: AtomicBool,
}

/// Clears the running flag however the import ends.
pub struct ImportRun<'a>(&'a ImportState);

impl ImportState {
    pub fn begin(&self) -> Result<ImportRun<'_>, String> {
        if self.running.swap(true, Ordering::AcqRel) {
            return Err(RUNNING.into());
        }
        self.cancel.store(false, Ordering::Release);
        Ok(ImportRun(self))
    }
}

impl Drop for ImportRun<'_> {
    fn drop(&mut self) {
        self.0.running.store(false, Ordering::Release);
    }
}

pub fn to_dto(info: LegacyInfo) -> LegacyLibrary {
    LegacyLibrary {
        name: info.name,
        kind: info.kind,
        preset: info.preset,
        editions: info.editions,
        files: info.files,
        tags: info.tags,
    }
}

/// The Library Desk library at `root`, if it is one (and not an Archivist library yet).
pub fn detect(root: &Path) -> Option<LegacyLibrary> {
    import::detect(root).map(to_dto)
}

pub fn import_error(e: archivist_core::Error) -> String {
    use archivist_core::Error as E;
    match e {
        E::NotLegacy(_) => NOT_LEGACY.into(),
        E::AlreadyLibrary(_) => {
            "This folder is already an Archivist library. Open it instead.".into()
        }
        E::Legacy(msg) => format!("Archivist couldn't read Library Desk's records ({msg})."),
        E::Io(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            "Archivist doesn't have permission to write to this folder.".into()
        }
        other => format!(
            "Bringing the library in didn't finish ({other}). Nothing was changed, so you can try again."
        ),
    }
}

/// Rate-limits `import://progress` (phase changes always go out).
pub struct Progress<R: Runtime> {
    app: AppHandle<R>,
    last: Mutex<(Option<Instant>, &'static str)>,
}

fn phase_name(p: ImportPhase) -> &'static str {
    match p {
        ImportPhase::Scanning => "scanning",
        ImportPhase::Importing => "importing",
        ImportPhase::Checking => "checking",
    }
}

impl<R: Runtime> Progress<R> {
    pub fn new(app: &AppHandle<R>) -> Self {
        Progress {
            app: app.clone(),
            last: Mutex::new((None, "")),
        }
    }

    pub fn update(&self, p: import::ImportProgress) {
        let phase = phase_name(p.phase);
        {
            let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
            let due = last.0.is_none_or(|t| t.elapsed() >= EMIT_EVERY);
            if !due && last.1 == phase {
                return;
            }
            *last = (Some(Instant::now()), phase);
        }
        self.emit(ImportProgress {
            phase,
            done: p.done,
            total: p.total,
            current_path: p.current_path,
            error: None,
        });
    }

    pub fn emit(&self, p: ImportProgress) {
        let _ = self.app.emit(IMPORT_EVENT, p);
    }

    pub fn finish(&self, phase: &'static str, error: Option<String>) {
        self.emit(ImportProgress {
            phase,
            done: 0,
            total: 0,
            current_path: None,
            error,
        });
    }
}
