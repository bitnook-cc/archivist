//! Which machine has a library open (design §3, review D2).
//!
//! The OS lock on `.archivist/lock` only protects a library on one machine: it does not
//! travel through Dropbox, OneDrive or iCloud. So while a library is open, a small stamp
//! file `.archivist/open-on.json` records a stable id of this installation, the host
//! name (for display) and a heartbeat time. It is a separate file from `lock`, because
//! sync clients cannot upload a file that is exclusively locked.
//!
//! - On open, a *fresh* stamp of another machine (heartbeat within
//!   [`STALE_AFTER_SECS`]) refuses the open with [`crate::Error::OpenElsewhere`];
//!   [`crate::OpenOptions::force`] opens anyway (the other machine crashed, or the sync
//!   is behind). A stale stamp is taken over.
//! - While open, the stamp must be refreshed about once a minute. There is no
//!   background thread: the app calls [`crate::Library::heartbeat`] on a timer
//!   ([`HEARTBEAT_EVERY`]); short CLI commands never need to.
//! - A clean close (dropping the `Library`) removes the stamp. Our own stamp found on
//!   open means the previous session on this machine did not close cleanly.
//!
//! The machine id is generated once per user account and kept outside the library, in
//! `<data dir>/archivist/machine-id` (`%LOCALAPPDATA%` on Windows,
//! `~/Library/Application Support` on macOS).

use crate::{library::write_atomic, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

/// Name of the stamp file inside the library's meta directory.
pub const STAMP_FILE: &str = "open-on.json";
/// A stamp whose heartbeat is older than this is stale (that machine is gone).
pub const STALE_AFTER_SECS: i64 = 10 * 60;
/// How often an open library should call [`crate::Library::heartbeat`].
pub const HEARTBEAT_EVERY: Duration = Duration::from_secs(60);

/// Contents of the stamp file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineStamp {
    /// Stable id of the installation (per user account) that has the library open.
    pub machine_id: String,
    /// Host name, for display only.
    pub host: String,
    /// Unix seconds when the library was opened.
    pub opened: i64,
    /// Unix seconds of the last heartbeat.
    pub heartbeat: i64,
}

impl MachineStamp {
    /// Whether the stamp is recent enough that its machine may still be using the
    /// library.
    pub fn is_fresh(&self, now: i64) -> bool {
        now - self.heartbeat < STALE_AFTER_SECS
    }
}

/// This installation's machine id, created on first use.
pub fn machine_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        let Some(path) = machine_id_path() else {
            return format!("host:{}", host_name());
        };
        if let Ok(text) = fs::read_to_string(&path) {
            let id = text.trim();
            if !id.is_empty() {
                return id.to_owned();
            }
        }
        let id = uuid::Uuid::new_v4().to_string();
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
    Some(dirs::data_local_dir()?.join("archivist").join("machine-id"))
}

/// This machine's host name (for display), or `"this computer"` if unknown.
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

/// Our stamp, held by an open [`crate::Library`]; removed when dropped (clean close),
/// unless another machine has taken the library over in the meantime.
#[derive(Debug)]
pub(crate) struct StampGuard {
    meta_dir: PathBuf,
    stamp: MachineStamp,
}

impl StampGuard {
    pub fn new(meta_dir: &Path, now: i64) -> Result<StampGuard> {
        let stamp = MachineStamp {
            machine_id: machine_id().to_owned(),
            host: host_name().to_owned(),
            opened: now,
            heartbeat: now,
        };
        write(meta_dir, &stamp)?;
        Ok(StampGuard {
            meta_dir: meta_dir.to_owned(),
            stamp,
        })
    }

    pub fn heartbeat(&mut self, now: i64) -> Result<()> {
        self.stamp.heartbeat = now;
        write(&self.meta_dir, &self.stamp)
    }
}

impl Drop for StampGuard {
    fn drop(&mut self) {
        let ours = read(&self.meta_dir).map_or(true, |s| s.machine_id == self.stamp.machine_id);
        if ours {
            let _ = fs::remove_file(path(&self.meta_dir));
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
    fn machine_id_is_stable() {
        assert_eq!(machine_id(), machine_id());
        assert!(!machine_id().is_empty());
        assert!(!host_name().is_empty());
    }
}
