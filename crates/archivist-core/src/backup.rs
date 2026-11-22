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
//! to open ([`crate::Error::CatalogDamaged`]) or is missing
//! ([`crate::Error::CatalogMissing`]) can be recovered. A scan after a restore
//! reconciles the files.
//!
//! Each catalog has a lineage ([`META_LINEAGE`]) carried in its snapshots' names;
//! retention only ever deletes snapshots of the current lineage (review C24). A restore
//! takes the same ownership as opening (lock and machine stamp, review C25) and leaves
//! a marker ([`RESTORE_MARKER`]) while it swaps files, so an interrupted restore is
//! finished or undone on the next open.

use crate::{catalog::CATALOG_FILE, journal, lock::LibraryLock, Error, Result, META_DIR};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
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

/// `meta` key of the catalog's lineage: a random id given to a catalog when it is
/// created (or first opened by a build that knows lineages), kept by migrations and
/// restores. Snapshots carry it in their name, so retention never deletes the
/// snapshots of another catalog (a new, empty catalog must not rotate the good
/// snapshots out).
pub const META_LINEAGE: &str = "lineage";
/// `meta` key set on a catalog that received its lineage when it already existed: the
/// snapshots taken before lineages existed (no lineage in the name) are its own.
pub const META_LINEAGE_LEGACY: &str = "lineage_legacy";

/// Marker file in the meta directory while [`restore`] swaps the catalog; an
/// interrupted restore is finished or undone on the next open or restore.
pub const RESTORE_MARKER: &str = "restore-pending.json";
const STAGED_SUFFIX: &str = ".restore.tmp";

/// One snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackupInfo {
    /// `YYYYMMDD-HHMMSS-<change counter>[-<lineage>]` (UTC); pass it to [`restore`].
    pub id: String,
    /// Unix seconds when it was taken.
    pub created: i64,
    pub size: u64,
    /// The catalog's change counter at that time.
    pub change_counter: u64,
    /// The lineage of the catalog it was taken from ([`META_LINEAGE`]); `None` for
    /// snapshots taken before lineages existed.
    pub lineage: Option<String>,
    /// Path of the snapshot file.
    pub path: PathBuf,
}

fn backup_dir(meta_dir: &Path) -> PathBuf {
    meta_dir.join(BACKUP_DIR)
}

/// Whether `s` can be a lineage (it is part of a file name).
fn valid_lineage(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && s.chars().all(|c| c.is_ascii_alphanumeric())
}

/// `20261121-153012-7[-ab12cd34]` → (created, counter, lineage).
fn parse_id(id: &str) -> Option<(i64, u64, Option<String>)> {
    let mut parts = id.splitn(4, '-');
    let (date, time, counter) = (parts.next()?, parts.next()?, parts.next()?);
    let lineage = match parts.next() {
        Some(l) if valid_lineage(l) => Some(l.to_owned()),
        Some(_) => return None,
        None => None,
    };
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
    Some((days * 86_400 + h * 3600 + mi * 60 + s, counter, lineage))
}

/// Snapshots of the library at `root`, newest first. Works without opening the
/// library (also when its catalog is damaged or missing).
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
        let Some((created, change_counter, lineage)) = parse_id(id) else {
            continue;
        };
        out.push(BackupInfo {
            id: id.to_owned(),
            created,
            size: entry.metadata().map_or(0, |m| m.len()),
            change_counter,
            lineage,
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
    inspect(path).map(|_| ())
}

/// What [`inspect`] read from a catalog without changing it.
#[derive(Debug, Default)]
pub(crate) struct CatalogFacts {
    /// `meta.library_id`, if set.
    pub library_id: Option<String>,
}

/// Check the catalog at `path` (`PRAGMA quick_check`) and read which library it
/// belongs to, without migrating or writing (review C26: a foreign catalog is refused
/// before it is snapshotted or migrated). Never creates the file.
pub(crate) fn inspect(path: &Path) -> Result<CatalogFacts> {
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
    Ok(CatalogFacts {
        library_id: meta_value(&conn, crate::library::META_LIBRARY_ID),
    })
}

/// A `meta` value, read leniently (no table or no row: `None`).
fn meta_value(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| {
        r.get::<_, String>(0)
    })
    .optional()
    .ok()
    .flatten()
}

/// Remove `catalog-*.tmp` leftovers of interrupted snapshots.
fn remove_leftovers(meta_dir: &Path) {
    let Ok(entries) = fs::read_dir(backup_dir(meta_dir)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(PREFIX) && name.ends_with(".tmp") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// On open, after [`inspect`]: take a snapshot unless nothing changed since the last
/// one of this catalog's lineage (or `keep` is 0). `force` takes one anyway (e.g.
/// after a session that did not close cleanly). Returns the new snapshot, if one was
/// taken. The caller treats a failure as a warning, never as a reason not to open
/// (review C26).
pub(crate) fn snapshot(meta_dir: &Path, keep: usize, force: bool) -> Result<Option<BackupInfo>> {
    remove_leftovers(meta_dir);
    if keep == 0 {
        return Ok(None);
    }
    let catalog = meta_dir.join(CATALOG_FILE);
    let conn = Connection::open_with_flags(&catalog, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let counter: u64 = meta_value(&conn, crate::catalog::META_CHANGE_COUNTER)
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let lineage = meta_value(&conn, META_LINEAGE).filter(|l| valid_lineage(l));
    let legacy = lineage.is_none() || meta_value(&conn, META_LINEAGE_LEGACY).is_some();
    let ours = |b: &BackupInfo| match &b.lineage {
        Some(l) => lineage.as_ref() == Some(l),
        None => legacy,
    };
    let latest = list_in(meta_dir)?.into_iter().find(|b| ours(b));
    if !force && latest.is_some_and(|b| b.change_counter == counter) {
        return Ok(None);
    }
    let dir = backup_dir(meta_dir);
    fs::create_dir_all(&dir)?;
    let now = journal::unix_now();
    let (date, time) = journal::utc_parts(now);
    let id = match &lineage {
        Some(lineage) => format!("{date}-{time}-{counter}-{lineage}"),
        None => format!("{date}-{time}-{counter}"),
    };
    let path = dir.join(format!("{PREFIX}{id}{SUFFIX}"));
    if path.exists() {
        return Ok(None); // same second, same content
    }
    let tmp = dir.join(format!("{PREFIX}{id}{SUFFIX}.tmp"));
    let _ = fs::remove_file(&tmp);
    let made = conn
        .execute("VACUUM INTO ?1", [tmp.to_string_lossy().as_ref()])
        .map_err(Error::from)
        .and_then(|_| {
            drop(conn);
            Ok(fs::rename(&tmp, &path)?)
        });
    if let Err(e) = made {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    prune(meta_dir, keep, &ours);
    Ok(Some(BackupInfo {
        id,
        created: now,
        size: fs::metadata(&path).map_or(0, |m| m.len()),
        change_counter: counter,
        lineage,
        path,
    }))
}

/// Delete all but the newest `keep` snapshots among those `ours` accepts (the current
/// catalog's lineage): snapshots of another lineage are never deleted. A snapshot that
/// cannot be deleted (a sync client holds it) is left for next time.
fn prune(meta_dir: &Path, keep: usize, ours: &dyn Fn(&BackupInfo) -> bool) {
    let Ok(all) = list_in(meta_dir) else { return };
    for old in all.into_iter().filter(|b| ours(b)).skip(keep) {
        if let Err(e) = fs::remove_file(&old.path) {
            tracing::warn!(%e, path = %old.path.display(), "could not delete an old snapshot");
        }
    }
}

/// A free name for the catalog a restore replaces: `replaced-<date>-<time>.sqlite3`, or
/// with `-2`, `-3`, … when restores happen within one second (an existing file, or its
/// `-wal` / `-journal`, is never overwritten).
fn aside_path(meta: &Path, now: i64) -> PathBuf {
    let (date, time) = journal::utc_parts(now);
    let taken =
        |p: &Path| p.exists() || ["-wal", "-journal"].iter().any(|s| suffixed(p, s).exists());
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

/// `path` with `suffix` appended to its file name.
fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", path.display()))
}

/// Contents of [`RESTORE_MARKER`].
#[derive(Debug, Serialize, Deserialize)]
struct RestoreMarker {
    /// Where the replaced catalog goes (with its `-wal` / `-journal`).
    aside: PathBuf,
}

/// Replace the catalog of the library at `root` with snapshot `id` (see [`list`]).
/// The library must not be open: this takes the same ownership as opening it (the
/// lock; another computer's fresh stamp refuses with [`Error::OpenElsewhere`]) and
/// holds it for the whole replacement. The current catalog is not deleted: it is
/// moved aside to `.archivist/backups/replaced-<time>.sqlite3` (with its `-wal` or
/// `-journal`), so a restore can be undone by hand. A snapshot of another library is
/// refused ([`Error::WrongCatalog`]). Scan afterwards to reconcile the files.
pub fn restore(root: &Path, id: &str) -> Result<()> {
    restore_with(root, id, crate::OpenOptions::default())
}

/// [`restore`] with options: `force` overrides another computer's stamp, as for
/// [`crate::Library::open_with`].
pub fn restore_with(root: &Path, id: &str, options: crate::OpenOptions) -> Result<()> {
    let meta = root.join(META_DIR);
    let config_id = crate::library::read_library_id(root)?;
    let _lock = LibraryLock::acquire(&meta)?;
    let claim = crate::library::claim_stamp(&meta, options)?;
    finish_interrupted(&meta)?;
    let snapshot = list_in(&meta)?
        .into_iter()
        .find(|b| b.id == id)
        .ok_or_else(|| Error::BackupNotFound(id.to_owned()))?;
    let facts = inspect(&snapshot.path)?;
    if facts.library_id.is_some_and(|found| found != config_id) {
        return Err(Error::WrongCatalog {
            path: snapshot.path,
        });
    }
    let catalog = meta.join(CATALOG_FILE);
    let aside = aside_path(&meta, journal::unix_now());
    // Stage a durable copy first, so a failure leaves the current catalog in place.
    let staged = suffixed(&catalog, STAGED_SUFFIX);
    fs::copy(&snapshot.path, &staged)?;
    fs::File::options().write(true).open(&staged)?.sync_all()?;
    // The marker says how to finish or undo the swap if it is interrupted.
    let marker = RestoreMarker { aside };
    crate::library::write_atomic(
        &meta.join(RESTORE_MARKER),
        &serde_json::to_vec(&marker).expect("marker serializes"),
    )?;
    swap_in(&meta, &marker.aside)?;
    drop(claim);
    Ok(())
}

/// Move the current catalog aside (its `-wal` / `-journal` first, the main file last,
/// so an interruption never pairs the new catalog with the old log), put the staged
/// copy in its place and remove the marker.
fn swap_in(meta: &Path, aside: &Path) -> Result<()> {
    let catalog = meta.join(CATALOG_FILE);
    let staged = suffixed(&catalog, STAGED_SUFFIX);
    let shm = suffixed(&catalog, "-shm");
    if shm.exists() {
        fs::remove_file(&shm)?;
    }
    for suffix in ["-wal", "-journal", ""] {
        let from = suffixed(&catalog, suffix);
        if from.exists() {
            fs::rename(&from, suffixed(aside, suffix))?;
        }
    }
    fs::rename(&staged, &catalog)?;
    crate::filing::fsops::sync_dir(meta);
    fs::remove_file(meta.join(RESTORE_MARKER))?;
    crate::filing::fsops::sync_dir(meta);
    Ok(())
}

/// Finish or undo a [`restore`] that was interrupted (its marker is still there).
/// Called with the lock held, on open and before a restore. Returns whether there was
/// one.
pub(crate) fn finish_interrupted(meta: &Path) -> Result<bool> {
    let marker_path = meta.join(RESTORE_MARKER);
    let text = match fs::read(&marker_path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let catalog = meta.join(CATALOG_FILE);
    let staged = suffixed(&catalog, STAGED_SUFFIX);
    let marker: Option<RestoreMarker> = serde_json::from_slice(&text).ok();
    match (staged.is_file(), catalog.exists(), marker) {
        // The old catalog is aside and the new one staged (synced before the marker
        // was written): finish.
        (true, false, Some(marker)) => {
            tracing::warn!("finishing an interrupted restore");
            swap_in(meta, &marker.aside)?;
            return Ok(true);
        }
        (true, false, None) => {
            tracing::warn!("finishing an interrupted restore");
            fs::rename(&staged, &catalog)?;
            fs::remove_file(&marker_path)?;
        }
        // The swap had not started, or had only moved the old log aside: undo.
        (true, true, marker) => {
            tracing::warn!("undoing an interrupted restore");
            if let Some(marker) = marker {
                for suffix in ["-wal", "-journal"] {
                    let moved = suffixed(&marker.aside, suffix);
                    let back = suffixed(&catalog, suffix);
                    if moved.exists() && !back.exists() {
                        fs::rename(&moved, &back)?;
                    }
                }
            }
            fs::remove_file(&staged)?;
            fs::remove_file(&marker_path)?;
        }
        // The new catalog is in place: only the marker is left.
        (false, true, _) => fs::remove_file(&marker_path)?,
        // Neither: put the replaced catalog back if it is there.
        (false, false, marker) => {
            tracing::warn!("undoing an interrupted restore");
            if let Some(marker) = marker {
                for suffix in ["-wal", "-journal", ""] {
                    let moved = suffixed(&marker.aside, suffix);
                    if moved.exists() {
                        fs::rename(&moved, suffixed(&catalog, suffix))?;
                    }
                }
            }
            fs::remove_file(&marker_path)?;
        }
    }
    crate::filing::fsops::sync_dir(meta);
    Ok(true)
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
        assert_eq!(
            parse_id(&format!("{date}-{time}-12")),
            Some((now, 12, None))
        );
        assert_eq!(
            parse_id(&format!("{date}-{time}-12-ab12cd34")),
            Some((now, 12, Some("ab12cd34".into())))
        );
        assert_eq!(parse_id(&format!("{date}-{time}-12-a.b")), None);
        assert_eq!(parse_id("2026-1-2"), None);
        assert_eq!(parse_id("20261121-153012-x"), None);
    }

    /// Each interruption point of the swap is finished or undone on the next open.
    #[test]
    fn c25_interrupted_restore_is_finished_or_undone() {
        let dir = tempfile::tempdir().unwrap();
        let meta = dir.path();
        fs::create_dir_all(backup_dir(meta)).unwrap();
        let catalog = meta.join(CATALOG_FILE);
        let staged = suffixed(&catalog, STAGED_SUFFIX);
        let aside = backup_dir(meta).join("replaced-x.sqlite3");
        let marker = || {
            fs::write(
                meta.join(RESTORE_MARKER),
                serde_json::to_vec(&RestoreMarker {
                    aside: aside.clone(),
                })
                .unwrap(),
            )
            .unwrap()
        };
        let read = |p: &Path| fs::read_to_string(p).ok();

        // Old log moved aside, main file not yet: undo, the log goes back.
        fs::write(&catalog, "old").unwrap();
        fs::write(suffixed(&aside, "-wal"), "oldwal").unwrap();
        fs::write(&staged, "new").unwrap();
        marker();
        assert!(finish_interrupted(meta).unwrap());
        assert_eq!(read(&catalog).as_deref(), Some("old"));
        assert_eq!(read(&suffixed(&catalog, "-wal")).as_deref(), Some("oldwal"));
        assert!(!staged.exists() && !meta.join(RESTORE_MARKER).exists());

        // Old catalog aside, new one staged: finish.
        fs::remove_file(suffixed(&catalog, "-wal")).unwrap();
        fs::rename(&catalog, &aside).unwrap();
        fs::write(&staged, "new").unwrap();
        marker();
        assert!(finish_interrupted(meta).unwrap());
        assert_eq!(read(&catalog).as_deref(), Some("new"));
        assert_eq!(read(&aside).as_deref(), Some("old"));
        assert!(!meta.join(RESTORE_MARKER).exists());

        // Nothing pending.
        assert!(!finish_interrupted(meta).unwrap());
    }
}
