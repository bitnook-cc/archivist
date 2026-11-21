//! Recently opened libraries, shared by the app and the CLI.
//!
//! Kept as `recent.json` in the per-user settings folder ([`crate::home`]). Newest
//! first, at most [`MAX`] entries. A folder that is still there but no longer a library
//! is dropped when listed; one that cannot be reached right now (an unplugged drive, a
//! share that is not connected) is kept and marked unavailable.
//!
//! The free functions use the user's folder; [`RecentList::in_dir`] works on another
//! folder (tests, or a caller with its own settings location).

use crate::{journal, library::write_atomic, META_DIR};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Entries kept.
pub const MAX: usize = 10;
/// File name inside the settings folder.
pub const RECENT_FILE: &str = "recent.json";

/// One recently opened library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentLibrary {
    /// The library root (absolute).
    pub root: PathBuf,
    pub name: String,
    /// Preset id (`comics`, `ttrpg`, …).
    pub kind: String,
    /// When it was last opened: ISO 8601, UTC.
    pub opened_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_count: Option<u64>,
    /// The folder can be reached and holds a library right now. Computed on every
    /// [`RecentList::list`]; not stored.
    #[serde(default = "yes", skip_deserializing)]
    pub available: bool,
}

fn yes() -> bool {
    true
}

/// Serializes read-modify-write of recent lists within this process.
static LOCK: Mutex<()> = Mutex::new(());

/// Whether two roots name the same library (case-insensitive on Windows).
pub fn same_root(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

/// A recent list stored in one folder.
#[derive(Debug, Clone)]
pub struct RecentList {
    /// `None` when there is no settings folder: the list is then always empty.
    path: Option<PathBuf>,
}

impl RecentList {
    /// The list in this user's settings folder ([`crate::home::dir`]).
    pub fn user() -> RecentList {
        RecentList {
            path: crate::home::dir().map(|d| d.join(RECENT_FILE)),
        }
    }

    /// The list kept in `dir` (as `dir/recent.json`).
    pub fn in_dir(dir: impl AsRef<Path>) -> RecentList {
        RecentList {
            path: Some(dir.as_ref().join(RECENT_FILE)),
        }
    }

    /// The file, if there is a settings folder.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn read(&self) -> Vec<RecentLibrary> {
        let Some(path) = &self.path else {
            return Vec::new();
        };
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn write(&self, list: &[RecentLibrary]) {
        let Some(path) = &self.path else { return };
        let text = serde_json::to_vec_pretty(list).expect("recent list serializes");
        let saved = path
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .map_err(crate::Error::from)
            .and_then(|()| write_atomic(path, &text));
        if let Err(e) = saved {
            tracing::warn!(
                "could not save the recent libraries to {}: {e}",
                path.display()
            );
        }
    }

    /// Newest first. A folder that is there but no longer a library is dropped; one
    /// that cannot be reached is kept with `available: false`.
    pub fn list(&self) -> Vec<RecentLibrary> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let all = self.read();
        let mut kept = Vec::with_capacity(all.len());
        for mut r in all.iter().cloned() {
            let is_library = r.root.join(META_DIR).is_dir();
            if !is_library && r.root.is_dir() {
                continue; // the folder is there, the library is gone
            }
            r.available = is_library;
            kept.push(r);
        }
        if kept.len() != all.len() {
            self.write(&kept);
        }
        kept
    }

    /// Whether `root` is on the list.
    pub fn contains(&self, root: &Path) -> bool {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.read().iter().any(|r| same_root(&r.root, root))
    }

    /// Move `root` to the top, adding it if new (the list keeps [`MAX`] entries). An
    /// unknown `item_count` keeps the remembered one.
    pub fn touch(&self, root: &Path, name: &str, kind: &str, item_count: Option<u64>) {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut list = self.read();
        let previous = list
            .iter()
            .position(|r| same_root(&r.root, root))
            .map(|i| list.remove(i));
        list.insert(
            0,
            RecentLibrary {
                root: root.to_owned(),
                name: name.to_owned(),
                kind: kind.to_owned(),
                opened_at: journal::iso_utc(journal::unix_now()),
                item_count: item_count.or(previous.and_then(|p| p.item_count)),
                available: true,
            },
        );
        list.truncate(MAX);
        self.write(&list);
    }

    /// Update the remembered name and item count without reordering (no-op when
    /// `root` is not on the list).
    pub fn update(&self, root: &Path, name: Option<&str>, item_count: Option<u64>) {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut list = self.read();
        let Some(entry) = list.iter_mut().find(|r| same_root(&r.root, root)) else {
            return;
        };
        if let Some(name) = name {
            entry.name = name.to_owned();
        }
        if item_count.is_some() {
            entry.item_count = item_count;
        }
        self.write(&list);
    }

    /// Forget `root`; returns whether it was on the list.
    pub fn remove(&self, root: &Path) -> bool {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut list = self.read();
        let before = list.len();
        list.retain(|r| !same_root(&r.root, root));
        let removed = list.len() != before;
        if removed {
            self.write(&list);
        }
        removed
    }
}

/// This user's recent libraries, newest first ([`RecentList::list`]).
pub fn list() -> Vec<RecentLibrary> {
    RecentList::user().list()
}

/// Put the library at `root` at the top of this user's list ([`RecentList::touch`]).
pub fn touch(root: &Path, name: &str, kind: &str, item_count: Option<u64>) {
    RecentList::user().touch(root, name, kind, item_count);
}

/// Update name and item count in this user's list ([`RecentList::update`]).
pub fn update(root: &Path, name: Option<&str>, item_count: Option<u64>) {
    RecentList::user().update(root, name, item_count);
}

/// Forget `root` in this user's list ([`RecentList::remove`]).
pub fn remove(root: &Path) -> bool {
    RecentList::user().remove(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_capped_and_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecentList::in_dir(dir.path().join("cfg"));
        let libs: Vec<_> = (0..12)
            .map(|i| {
                let p = dir.path().join(format!("lib{i}"));
                fs::create_dir_all(p.join(META_DIR)).unwrap();
                p
            })
            .collect();
        for (i, p) in libs.iter().enumerate() {
            store.touch(p, &format!("L{i}"), "comics", None);
        }
        let list = store.list();
        assert_eq!(list.len(), MAX);
        assert_eq!(list[0].name, "L11");
        assert!(list[0].opened_at.ends_with('Z'));
        store.touch(&libs[5], "L5", "comics", Some(3));
        assert_eq!(store.list()[0].item_count, Some(3));
        // Touching again without a count keeps the remembered one.
        store.touch(&libs[5], "L5", "comics", None);
        assert_eq!(store.list()[0].item_count, Some(3));
        store.update(&libs[5], Some("Renamed"), Some(4));
        assert_eq!(store.list()[0].name, "Renamed");
        assert_eq!(store.list()[0].item_count, Some(4));
        fs::remove_dir_all(libs[5].join(META_DIR)).unwrap();
        assert!(store.list().iter().all(|r| r.name != "Renamed"));
        // An unreachable folder (unplugged drive) stays, marked unavailable.
        fs::remove_dir_all(&libs[11]).unwrap();
        let list = store.list();
        let gone = list.iter().find(|r| r.name == "L11").unwrap();
        assert!(!gone.available);
        assert!(list.iter().filter(|r| r.name != "L11").all(|r| r.available));
        assert!(store.contains(&libs[11]));
        assert!(store.remove(&libs[11]));
        assert!(!store.remove(&libs[11]));
        assert!(!store.contains(&libs[11]));
    }
}
