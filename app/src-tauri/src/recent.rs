//! Recently opened libraries, persisted as `recent.json` in the app config dir.

use archivist_core::META_DIR;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX: usize = 10;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentLibrary {
    pub root: PathBuf,
    pub name: String,
    pub kind: String,
    /// ISO 8601 (UTC).
    pub opened_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_count: Option<u64>,
}

/// The recent list file; all access is serialized.
pub struct RecentStore {
    path: Option<PathBuf>,
    lock: Mutex<()>,
}

fn same_root(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

impl RecentStore {
    /// `path` is `None` when the config dir is unavailable; the list is then empty.
    pub fn new(path: Option<PathBuf>) -> Self {
        RecentStore {
            path,
            lock: Mutex::new(()),
        }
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
        let result = (|| -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("json.tmp");
            fs::write(&tmp, serde_json::to_vec_pretty(list).expect("serializes"))?;
            fs::rename(&tmp, path)
        })();
        if let Err(e) = result {
            eprintln!("archivist: could not save recent libraries: {e}");
        }
    }

    /// Most recent first; folders that are no longer libraries are dropped.
    pub fn list(&self) -> Vec<RecentLibrary> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let all = self.read();
        let live: Vec<_> = all
            .iter()
            .filter(|r| r.root.join(META_DIR).is_dir())
            .cloned()
            .collect();
        if live.len() != all.len() {
            self.write(&live);
        }
        live
    }

    /// Move `root` to the top (adding it if new).
    pub fn touch(&self, root: &Path, name: &str, kind: &str, item_count: Option<u64>) {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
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
                opened_at: iso_now(),
                item_count: item_count.or(previous.and_then(|p| p.item_count)),
            },
        );
        list.truncate(MAX);
        self.write(&list);
    }

    /// Update the remembered item count (and name) without reordering.
    pub fn update(&self, root: &Path, name: Option<&str>, item_count: Option<u64>) {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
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
}

/// Current time as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn iso_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    iso_from_unix(secs)
}

fn iso_from_unix(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_dates() {
        assert_eq!(iso_from_unix(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_unix(1_795_256_400), "2026-11-21T10:20:00Z");
        assert_eq!(iso_from_unix(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn most_recent_first_and_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecentStore::new(Some(dir.path().join("cfg/recent.json")));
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
        store.touch(&libs[5], "L5", "comics", Some(3));
        assert_eq!(store.list()[0].item_count, Some(3));
        fs::remove_dir_all(libs[5].join(META_DIR)).unwrap();
        assert!(store.list().iter().all(|r| r.name != "L5"));
    }
}
