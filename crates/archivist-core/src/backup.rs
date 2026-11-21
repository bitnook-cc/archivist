//! Automatic catalog snapshots in `.archivist/backups/` (design §3, review D3).
//!
//! When a library is opened, before any migration runs, the catalog is checked
//! (`PRAGMA quick_check`) and a snapshot is taken with `VACUUM INTO` (never a file copy:
//! the catalog is in WAL mode). A snapshot is skipped when nothing changed since the
//! last one: the catalog's change counter (`meta.change_counter`, bumped once per
//! session that wrote anything) is part of the snapshot name. The newest
//! `[backups] keep` snapshots are kept (default [`DEFAULT_KEEP`]).
//!
//! [`list`] and [`restore`] work on the library folder alone, so a catalog that fails
//! to open ([`crate::Error::CatalogDamaged`]) can be recovered. A scan after a restore
//! reconciles the files.

use crate::{catalog::CATALOG_FILE, journal, lock::LibraryLock, Error, Result, META_DIR};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Folder of the snapshots inside the meta directory.
pub const BACKUP_DIR: &str = "backups";
/// Snapshots kept unless `[backups] keep` says otherwise.
pub const DEFAULT_KEEP: usize = 5;

const PREFIX: &str = "catalog-";
const SUFFIX: &str = ".sqlite3";

/// One snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackupInfo {
    /// `YYYYMMDD-HHMMSS-<change counter>` (UTC); pass it to [`restore`].
    pub id: String,
    /// Unix seconds when it was taken.
    pub created: i64,
    pub size: u64,
    /// The catalog's change counter at that time.
    pub change_counter: u64,
    /// Path of the snapshot file.
    pub path: PathBuf,
}

fn backup_dir(meta_dir: &Path) -> PathBuf {
    meta_dir.join(BACKUP_DIR)
}

/// `20261121-153012-7` → (created, counter).
fn parse_id(id: &str) -> Option<(i64, u64)> {
    let mut parts = id.splitn(3, '-');
    let (date, time, counter) = (parts.next()?, parts.next()?, parts.next()?);
    if date.len() != 8 || time.len() != 6 {
        return None;
    }
    let counter = counter.parse().ok()?;
    let num = |s: &str| s.parse::<i64>().ok();
    let (y, mo, d) = (num(&date[..4])?, num(&date[4..6])?, num(&date[6..])?);
    let (h, mi, s) = (num(&time[..2])?, num(&time[2..4])?, num(&time[4..])?);
    // Days from civil (Howard Hinnant's algorithm), the inverse of `journal::utc_parts`.
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((days * 86_400 + h * 3600 + mi * 60 + s, counter))
}

/// Snapshots of the library at `root`, newest first. Works without opening the
/// library (also when its catalog is damaged).
pub fn list(root: &Path) -> Result<Vec<BackupInfo>> {
    list_in(&root.join(META_DIR))
}

fn list_in(meta_dir: &Path) -> Result<Vec<BackupInfo>> {
    let dir = backup_dir(meta_dir);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name
            .strip_prefix(PREFIX)
            .and_then(|rest| rest.strip_suffix(SUFFIX))
        else {
            continue;
        };
        let Some((created, change_counter)) = parse_id(id) else {
            continue;
        };
        out.push(BackupInfo {
            id: id.to_owned(),
            created,
            size: entry.metadata().map_or(0, |m| m.len()),
            change_counter,
            path: entry.path(),
        });
    }
    out.sort_by(|a, b| {
        (b.created, b.change_counter, &b.id).cmp(&(a.created, a.change_counter, &a.id))
    });
    Ok(out)
}

/// Check the catalog at `path` (`PRAGMA quick_check`), without migrating or writing.
pub fn check_catalog(path: &Path) -> Result<()> {
    let damaged = |detail: String| Error::CatalogDamaged {
        path: path.to_owned(),
        detail,
    };
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|e| damaged(e.to_string()))?;
    let result: String = conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(|e| damaged(e.to_string()))?;
    if result != "ok" {
        return Err(damaged(result));
    }
    Ok(())
}

/// On open: check the catalog and take a snapshot unless nothing changed since the
/// last one (or `keep` is 0). `force` takes one anyway (e.g. after a session that did
/// not close cleanly). Returns the new snapshot, if one was taken.
pub(crate) fn on_open(meta_dir: &Path, keep: usize, force: bool) -> Result<Option<BackupInfo>> {
    let catalog = meta_dir.join(CATALOG_FILE);
    if !catalog.is_file() {
        return Ok(None);
    }
    check_catalog(&catalog)?;
    if keep == 0 {
        return Ok(None);
    }
    let conn = Connection::open(&catalog)?;
    let counter: u64 = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [crate::catalog::META_CHANGE_COUNTER],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let existing = list_in(meta_dir)?;
    if !force
        && existing
            .first()
            .is_some_and(|b| b.change_counter == counter)
    {
        return Ok(None);
    }
    let dir = backup_dir(meta_dir);
    fs::create_dir_all(&dir)?;
    let now = journal::unix_now();
    let (date, time) = journal::utc_parts(now);
    let id = format!("{date}-{time}-{counter}");
    let path = dir.join(format!("{PREFIX}{id}{SUFFIX}"));
    if path.exists() {
        return Ok(None); // same second, same content
    }
    let tmp = dir.join(format!("{PREFIX}{id}{SUFFIX}.tmp"));
    let _ = fs::remove_file(&tmp);
    conn.execute("VACUUM INTO ?1", [tmp.to_string_lossy().as_ref()])?;
    drop(conn);
    fs::rename(&tmp, &path)?;
    prune(meta_dir, keep)?;
    Ok(Some(BackupInfo {
        id,
        created: now,
        size: fs::metadata(&path).map_or(0, |m| m.len()),
        change_counter: counter,
        path,
    }))
}

/// Delete all but the newest `keep` snapshots.
fn prune(meta_dir: &Path, keep: usize) -> Result<()> {
    for old in list_in(meta_dir)?.into_iter().skip(keep) {
        fs::remove_file(&old.path)?;
    }
    Ok(())
}

/// Replace the catalog of the library at `root` with snapshot `id` (see [`list`]).
/// The library must not be open (the lock is taken for the duration). The current
/// catalog is not deleted: it is moved aside to
/// `.archivist/backups/replaced-<time>.sqlite3` (with its `-wal`), so a restore can be
/// undone by hand. Scan afterwards to reconcile the files.
/// A free name for the catalog a restore replaces: `replaced-<date>-<time>.sqlite3`, or
/// with `-2`, `-3`, … when restores happen within one second (an existing file, or its
/// `-wal`, is never overwritten).
fn aside_path(meta: &Path, now: i64) -> PathBuf {
    let (date, time) = journal::utc_parts(now);
    let taken = |p: &Path| p.exists() || PathBuf::from(format!("{}-wal", p.display())).exists();
    (1u32..)
        .map(|n| {
            let counter = if n == 1 {
                String::new()
            } else {
                format!("-{n}")
            };
            backup_dir(meta).join(format!("replaced-{date}-{time}{counter}{SUFFIX}"))
        })
        .find(|p| !taken(p))
        .expect("some counter is free")
}

pub fn restore(root: &Path, id: &str) -> Result<()> {
    let meta = root.join(META_DIR);
    let _lock = LibraryLock::acquire(&meta)?;
    let snapshot = list_in(&meta)?
        .into_iter()
        .find(|b| b.id == id)
        .ok_or_else(|| Error::BackupNotFound(id.to_owned()))?;
    check_catalog(&snapshot.path)?;
    let catalog = meta.join(CATALOG_FILE);
    let aside = aside_path(&meta, journal::unix_now());
    // Stage the copy first, so a failure leaves the current catalog in place.
    let staged = meta.join(format!("{CATALOG_FILE}.restore.tmp"));
    fs::copy(&snapshot.path, &staged)?;
    for suffix in ["", "-wal", "-shm"] {
        let from = PathBuf::from(format!("{}{suffix}", catalog.display()));
        if from.exists() {
            if suffix == "-shm" {
                fs::remove_file(&from)?;
            } else {
                fs::rename(&from, format!("{}{suffix}", aside.display()))?;
            }
        }
    }
    fs::rename(&staged, &catalog)?;
    crate::filing::fsops::sync_dir(&meta);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaced_catalogs_never_overwrite_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let meta = dir.path();
        fs::create_dir_all(backup_dir(meta)).unwrap();
        let now = 1_795_000_000;
        let first = aside_path(meta, now);
        fs::write(&first, b"a").unwrap();
        let second = aside_path(meta, now);
        assert_ne!(first, second);
        fs::write(format!("{}-wal", second.display()), b"w").unwrap();
        let third = aside_path(meta, now);
        assert!(third != first && third != second);
        assert!(third.to_string_lossy().ends_with(&format!("-3{SUFFIX}")));
    }

    #[test]
    fn ids_round_trip() {
        let now = 1_795_000_000;
        let (date, time) = journal::utc_parts(now);
        assert_eq!(parse_id(&format!("{date}-{time}-12")), Some((now, 12)));
        assert_eq!(parse_id("2026-1-2"), None);
        assert_eq!(parse_id("20261121-153012-x"), None);
    }
}
