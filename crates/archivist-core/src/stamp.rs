//! Which machine has a library open (design §3, review D2, C27).
//!
//! The OS lock on `.archivist/lock` only protects a library on one machine: it does not
//! travel through Dropbox, OneDrive or iCloud. So while a library is open, a small stamp
//! file `.archivist/open-on.json` records a stable id of this installation, the host
//! name and a heartbeat time. It is a separate file from `lock`, because sync clients
//! cannot upload a file that is exclusively locked.
//!
//! - On open (and on restore), a *fresh* stamp of another machine refuses with
//!   [`crate::Error::OpenElsewhere`]; [`crate::OpenOptions::force`] opens anyway (the
//!   other machine crashed, or the sync is behind). A stale stamp is taken over.
//!   Freshness tolerates [`CLOCK_SKEW_SECS`] of clock difference between machines, and
//!   a heartbeat from the future counts as fresh only within the same bound.
//! - While open, a background thread started with the stamp refreshes it every
//!   [`HEARTBEAT_EVERY`], for every writable session (the app and the CLI alike).
//!   Every heartbeat reads the stamp first: if another machine's stamp is there, or
//!   ours vanished after a gap longer than the stale time (this machine slept and
//!   someone took over meanwhile), the session has lost the library: it stops writing
//!   the stamp and [`StampHandle::ensure_owner`] (checked before every write
//!   operation of [`crate::Library`]) fails with [`crate::Error::TakenOver`].
//! - A clean close (dropping the `Library`) removes the stamp. Our own stamp found on
//!   open means the previous session on this machine did not close cleanly.
//!
//! A stamp is this machine's when both the machine id and the host name match. The
//! machine id is generated once per user account and kept outside the library, as
//! `machine-id` in the local (non-roaming) data folder ([`crate::home::local_dir`]), so
//! two computers sharing a roaming profile do not share it.

use crate::{library::write_atomic, Error, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, OnceLock},
    time::Duration,
};

/// File name of the machine id inside the local data folder ([`crate::home`]).
pub const MACHINE_ID_FILE: &str = "machine-id";
/// Name of the stamp file inside the library's meta directory.
pub const STAMP_FILE: &str = "open-on.json";
/// Clock difference between two machines that freshness tolerates.
pub const CLOCK_SKEW_SECS: i64 = 5 * 60;
/// A stamp whose heartbeat is older than this is stale (that machine is gone): ten
/// minutes without a heartbeat, plus [`CLOCK_SKEW_SECS`].
pub const STALE_AFTER_SECS: i64 = 10 * 60 + CLOCK_SKEW_SECS;
/// How often an open library's stamp is refreshed.
pub const HEARTBEAT_EVERY: Duration = Duration::from_secs(60);

/// Contents of the stamp file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineStamp {
    /// Stable id of the installation (per user account) that has the library open.
    pub machine_id: String,
    /// Host name: shown to the user, and compared with the id.
    pub host: String,
    /// Unix seconds when the library was opened.
    pub opened: i64,
    /// Unix seconds of the last heartbeat.
    pub heartbeat: i64,
}

impl MachineStamp {
    /// Whether the stamp is recent enough that its machine may still be using the
    /// library. A heartbeat from the future (that machine's clock is ahead) is fresh
    /// only within the same bound.
    pub fn is_fresh(&self, now: i64) -> bool {
        let age = now - self.heartbeat;
        age < STALE_AFTER_SECS && age > -STALE_AFTER_SECS
    }

    /// Whether this machine wrote the stamp: same machine id and host name.
    pub fn is_this_machine(&self) -> bool {
        self.machine_id == machine_id() && self.host == host_name()
    }
}

/// This installation's machine id, created on first use.
pub fn machine_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        let Some(path) = machine_id_path() else {
            return format!("host:{}", host_name());
        };
        let read = |p: &Path| {
            fs::read_to_string(p)
                .ok()
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
        };
        if let Some(id) = read(&path) {
            return id;
        }
        // Builds before C27 kept the id in the (roaming) settings folder: carry it over
        // so this machine's own stamps stay recognisable; the host name tells two
        // machines that shared it apart.
        let legacy = crate::home::dir()
            .map(|d| d.join(MACHINE_ID_FILE))
            .filter(|p| *p != path)
            .and_then(|p| read(&p));
        let id = legacy.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let saved = path
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .map_err(crate::Error::from)
            .and_then(|()| write_atomic(&path, id.as_bytes()));
        match saved {
            Ok(()) => id,
            // Not writable: fall back to something stable for this machine.
            Err(_) => format!("host:{}", host_name()),
        }
    })
}

fn machine_id_path() -> Option<PathBuf> {
    Some(crate::home::local_dir()?.join(MACHINE_ID_FILE))
}

/// This machine's host name, or `"this computer"` if unknown.
pub fn host_name() -> &'static str {
    static HOST: OnceLock<String> = OnceLock::new();
    HOST.get_or_init(|| {
        let from_env = ["COMPUTERNAME", "HOSTNAME"]
            .iter()
            .find_map(|var| std::env::var(var).ok().filter(|v| !v.trim().is_empty()));
        from_env
            .or_else(|| {
                let out = std::process::Command::new("hostname").output().ok()?;
                let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                (!name.is_empty()).then_some(name)
            })
            .unwrap_or_else(|| "this computer".into())
    })
}

pub(crate) fn path(meta_dir: &Path) -> PathBuf {
    meta_dir.join(STAMP_FILE)
}

/// The stamp in `meta_dir`, if there is a readable one.
pub fn read(meta_dir: &Path) -> Option<MachineStamp> {
    let text = fs::read_to_string(path(meta_dir)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Write `stamp` atomically.
pub(crate) fn write(meta_dir: &Path, stamp: &MachineStamp) -> Result<()> {
    let text = serde_json::to_vec_pretty(stamp).expect("stamp serializes");
    write_atomic(&path(meta_dir), &text)
}

/// Our stamp, held by an open [`crate::Library`] (or a restore); removed when dropped
/// (clean close), unless another machine has taken the library over in the meantime.
/// Starts the heartbeat thread, which ends when the guard is dropped.
#[derive(Debug)]
pub(crate) struct StampGuard {
    shared: Arc<Shared>,
}

#[derive(Debug)]
struct Shared {
    meta_dir: PathBuf,
    state: Mutex<State>,
    /// Wakes the heartbeat thread when the guard is dropped.
    closed: Condvar,
}

#[derive(Debug, Default)]
struct State {
    /// `None` once the library is closed: handles then do nothing.
    stamp: Option<MachineStamp>,
    /// The host that took the library over, once that was noticed.
    lost_to: Option<String>,
}

/// Refreshes an open library's stamp without access to the [`crate::Library`] (from
/// [`crate::Library::stamp_handle`]). Cheap to clone, `Send + Sync`. The core already
/// refreshes the stamp on its own thread; an app may also call
/// [`StampHandle::heartbeat`] on its own timer. Once the library is closed,
/// [`StampHandle::heartbeat`] does nothing (it never brings a removed stamp back).
#[derive(Debug, Clone)]
pub struct StampHandle {
    shared: Arc<Shared>,
}

/// Host shown when our stamp vanished while this machine was away.
const SOMEONE: &str = "another computer";

impl StampHandle {
    /// Write a fresh heartbeat (now) to the stamp file. A no-op after the library was
    /// closed. Fails with [`Error::TakenOver`] (and never writes again) once another
    /// machine has taken the library over.
    pub fn heartbeat(&self) -> Result<()> {
        self.heartbeat_at(crate::journal::unix_now())
    }

    pub(crate) fn heartbeat_at(&self, now: i64) -> Result<()> {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(host) = &state.lost_to {
            return Err(Error::TakenOver { host: host.clone() });
        }
        let Some(ours) = state.stamp.as_mut() else {
            return Ok(());
        };
        let gap = now - ours.heartbeat;
        let lost = match read(&self.shared.meta_dir) {
            Some(found) if found.is_this_machine() => None,
            Some(found) => Some(found.host),
            // Gone after a long gap: someone took over while this machine slept, and
            // has since closed.
            None if gap >= STALE_AFTER_SECS => Some(SOMEONE.to_owned()),
            None => None,
        };
        if let Some(host) = lost {
            tracing::warn!(%host, "the library was taken over by another computer");
            state.lost_to = Some(host.clone());
            return Err(Error::TakenOver { host });
        }
        ours.heartbeat = now;
        write(&self.shared.meta_dir, ours)
    }

    /// [`Error::TakenOver`] once another machine has taken the library over (noticed
    /// by a heartbeat, or by its stamp being in the file now); `Ok` otherwise, also
    /// after close.
    pub fn ensure_owner(&self) -> Result<()> {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(host) = &state.lost_to {
            return Err(Error::TakenOver { host: host.clone() });
        }
        if state.stamp.is_none() {
            return Ok(());
        }
        if let Some(found) = read(&self.shared.meta_dir).filter(|s| !s.is_this_machine()) {
            state.lost_to = Some(found.host.clone());
            return Err(Error::TakenOver { host: found.host });
        }
        Ok(())
    }

    /// Whether the library this handle belongs to is still open.
    pub fn is_open(&self) -> bool {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stamp
            .is_some()
    }
}

impl StampGuard {
    pub fn new(meta_dir: &Path, now: i64) -> Result<StampGuard> {
        let guard = Self::without_thread(meta_dir, now)?;
        let handle = guard.handle();
        let spawned = std::thread::Builder::new()
            .name("archivist-stamp".into())
            .spawn(move || beat(&handle));
        if let Err(e) = spawned {
            tracing::warn!(%e, "could not start the stamp heartbeat");
        }
        Ok(guard)
    }

    /// The guard alone, for tests that drive [`StampHandle::heartbeat_at`] by hand.
    pub(crate) fn without_thread(meta_dir: &Path, now: i64) -> Result<StampGuard> {
        let stamp = MachineStamp {
            machine_id: machine_id().to_owned(),
            host: host_name().to_owned(),
            opened: now,
            heartbeat: now,
        };
        write(meta_dir, &stamp)?;
        Ok(StampGuard {
            shared: Arc::new(Shared {
                meta_dir: meta_dir.to_owned(),
                state: Mutex::new(State {
                    stamp: Some(stamp),
                    lost_to: None,
                }),
                closed: Condvar::new(),
            }),
        })
    }

    pub fn handle(&self) -> StampHandle {
        StampHandle {
            shared: Arc::clone(&self.shared),
        }
    }
}

/// The heartbeat thread: refresh every [`HEARTBEAT_EVERY`] until the guard is dropped
/// or the library was taken over.
fn beat(handle: &StampHandle) {
    let shared = &handle.shared;
    loop {
        let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let (state, _) = shared
            .closed
            .wait_timeout_while(state, HEARTBEAT_EVERY, |s| s.stamp.is_some())
            .unwrap_or_else(|e| e.into_inner());
        if state.stamp.is_none() {
            return;
        }
        drop(state);
        match handle.heartbeat() {
            Err(Error::TakenOver { .. }) => return,
            Err(e) => tracing::warn!(%e, "could not refresh the machine stamp"),
            Ok(()) => {}
        }
    }
}

impl Drop for StampGuard {
    fn drop(&mut self) {
        // Holding the lock: a heartbeat on another thread cannot write after this.
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(_ours) = state.stamp.take() else {
            return;
        };
        self.shared.closed.notify_all();
        let meta_dir = &self.shared.meta_dir;
        let still_ours =
            state.lost_to.is_none() && read(meta_dir).is_none_or(|s| s.is_this_machine());
        if still_ours {
            let _ = fs::remove_file(path(meta_dir));
        }
    }
}

/// Whether a file in `.archivist/` is a sync client's conflict copy of the catalog:
/// `catalog (conflicted copy 2026-11-21).sqlite3` (Dropbox),
/// `catalog-LAPTOP.sqlite3` (OneDrive), `catalog (1).sqlite3`, `catalog 2.sqlite3`
/// (iCloud), and the same for the `-wal` / `-shm` files.
pub fn is_conflict_copy(name: &str) -> bool {
    let lower = name.to_lowercase();
    let ours = [
        "catalog.sqlite3",
        "catalog.sqlite3-wal",
        "catalog.sqlite3-shm",
        "catalog.sqlite3-journal",
    ];
    lower.starts_with("catalog")
        && lower.contains(".sqlite3")
        && !ours.contains(&lower.as_str())
        && !lower.ends_with(".tmp")
}

/// Conflict copies of the catalog in `meta_dir`, sorted.
pub fn conflict_copies(meta_dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = fs::read_dir(meta_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| is_conflict_copy(name))
        .collect();
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_copy_names() {
        for name in [
            "catalog (conflicted copy 2026-11-21).sqlite3",
            "catalog (Martin's conflicted copy).sqlite3",
            "catalog-LAPTOP.sqlite3",
            "catalog (1).sqlite3",
            "catalog 2.sqlite3",
            "catalog.sqlite3-wal (conflicted copy)",
        ] {
            assert!(is_conflict_copy(name), "{name}");
        }
        for name in [
            "catalog.sqlite3",
            "catalog.sqlite3-wal",
            "catalog.sqlite3-shm",
            "library.toml",
            "lock",
        ] {
            assert!(!is_conflict_copy(name), "{name}");
        }
    }

    #[test]
    fn stamp_handle_refreshes_without_the_guard_and_stops_after_close() {
        let dir = tempfile::tempdir().unwrap();
        let guard = StampGuard::new(dir.path(), 100).unwrap();
        let handle = guard.handle();
        let worker = handle.clone();
        std::thread::spawn(move || worker.heartbeat_at(500).unwrap())
            .join()
            .unwrap();
        assert_eq!(read(dir.path()).unwrap().heartbeat, 500);
        assert_eq!(read(dir.path()).unwrap().opened, 100);
        assert!(handle.is_open());
        drop(guard);
        assert!(read(dir.path()).is_none());
        assert!(!handle.is_open());
        handle.heartbeat().unwrap();
        assert!(
            read(dir.path()).is_none(),
            "a closed library's stamp stays removed"
        );
    }

    fn foreign(dir: &Path, heartbeat: i64) {
        let stamp = MachineStamp {
            machine_id: "other-machine".into(),
            host: "LAPTOP-2".into(),
            opened: heartbeat,
            heartbeat,
        };
        write(dir, &stamp).unwrap();
    }

    /// C27: a heartbeat reads the stamp first and never overwrites another machine's.
    #[test]
    fn c27_heartbeat_stops_when_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let guard = StampGuard::without_thread(dir.path(), 100).unwrap();
        let handle = guard.handle();
        handle.heartbeat_at(150).unwrap();
        handle.ensure_owner().unwrap();
        foreign(dir.path(), 160);
        assert!(matches!(
            handle.heartbeat_at(200),
            Err(Error::TakenOver { host }) if host == "LAPTOP-2"
        ));
        assert_eq!(read(dir.path()).unwrap().host, "LAPTOP-2");
        assert!(matches!(
            handle.ensure_owner(),
            Err(Error::TakenOver { .. })
        ));
        drop(guard);
        assert_eq!(
            read(dir.path()).unwrap().host,
            "LAPTOP-2",
            "closing leaves the new owner's stamp"
        );
    }

    /// C27: after a gap longer than the stale time (sleep), a vanished stamp means the
    /// library was taken over meanwhile; after a short gap it is written again.
    #[test]
    fn c27_vanished_stamp_after_a_long_gap_is_a_takeover() {
        let dir = tempfile::tempdir().unwrap();
        let guard = StampGuard::without_thread(dir.path(), 100).unwrap();
        let handle = guard.handle();
        fs::remove_file(path(dir.path())).unwrap();
        handle.heartbeat_at(160).unwrap();
        assert_eq!(read(dir.path()).unwrap().heartbeat, 160);
        fs::remove_file(path(dir.path())).unwrap();
        assert!(matches!(
            handle.heartbeat_at(160 + STALE_AFTER_SECS),
            Err(Error::TakenOver { .. })
        ));
        assert!(read(dir.path()).is_none());
    }

    #[test]
    fn c27_freshness_tolerates_clock_skew_within_a_bound() {
        let stamp = |heartbeat| MachineStamp {
            machine_id: "x".into(),
            host: "h".into(),
            opened: 0,
            heartbeat,
        };
        let now = 1_000_000;
        // Ten minutes and a bit behind (this clock is ahead): still fresh.
        assert!(stamp(now - 10 * 60 - 30).is_fresh(now));
        assert!(!stamp(now - STALE_AFTER_SECS).is_fresh(now));
        // From the future: fresh within the bound, not beyond it.
        assert!(stamp(now + 10 * 60).is_fresh(now));
        assert!(!stamp(now + 2 * 86_400).is_fresh(now));
    }

    #[test]
    fn machine_id_is_stable() {
        assert_eq!(machine_id(), machine_id());
        assert!(!machine_id().is_empty());
        assert!(!host_name().is_empty());
    }
}
