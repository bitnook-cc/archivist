//! Writing scan results to the catalog: blobs, locations, auto-created items, and the
//! rename / duplicate / content-change rules of design §4.1.

use super::{hasher::Hashed, walk::FileEntry, ScanReport};
use crate::{catalog, hash::ContentHash, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::{
    collections::{HashMap, HashSet},
    time::{SystemTime, UNIX_EPOCH},
};

/// `locations.state` values.
pub(crate) const PRESENT: &str = "present";
pub(crate) const PENDING: &str = "pending";
pub(crate) const MISSING: &str = "missing";

/// A `locations` row as loaded at the start of a scan (the stat cache).
#[derive(Debug, Clone)]
pub(crate) struct Cached {
    pub hash: Option<ContentHash>,
    pub size: u64,
    pub mtime: i64,
    pub file_key: Option<String>,
    pub state: String,
    pub disk_path: Option<String>,
}

impl Cached {
    /// Whether the file on disk still has the stat this row was hashed with.
    pub fn stat_matches(&self, file: &FileEntry) -> bool {
        self.size == file.size
            && self.mtime == file.mtime
            && match (&self.file_key, &file.file_key) {
                (Some(a), Some(b)) => super::platform::same_file_key(a, b),
                _ => true,
            }
    }
}

/// Load every location, keyed by path.
pub(crate) fn load_locations(conn: &Connection) -> Result<HashMap<String, Cached>> {
    let mut stmt =
        conn.prepare("SELECT path, hash, size, mtime, file_key, state, disk_path FROM locations")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            Cached {
                hash: r.get(1)?,
                size: r.get(2)?,
                mtime: r.get(3)?,
                file_key: r.get(4)?,
                state: r.get(5)?,
                disk_path: r.get(6)?,
            },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Mutable state shared by all write batches of one scan.
pub(crate) struct Recorder<'a> {
    /// Stat cache; rows consumed by renames are removed so they are not marked missing.
    pub cache: HashMap<String, Cached>,
    /// Every path found on disk in this scan.
    pub on_disk: &'a HashSet<String>,
    /// Folders (NFC, relative) that could not be listed: their contents are unknown.
    unreadable: &'a [String],
    pub report: &'a mut ScanReport,
    /// Items whose search text must be rebuilt.
    touched: HashSet<i64>,
    now: i64,
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Item title from a file name: stem with `_` and `.` turned into spaces.
pub(crate) fn title_from_path(rel: &str) -> String {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let stem = match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    };
    let cleaned = stem
        .replace(['_', '.'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        name.to_owned()
    } else {
        cleaned
    }
}

impl<'a> Recorder<'a> {
    pub fn new(
        cache: HashMap<String, Cached>,
        on_disk: &'a HashSet<String>,
        unreadable: &'a [String],
        report: &'a mut ScanReport,
    ) -> Self {
        Recorder {
            cache,
            on_disk,
            unreadable,
            report,
            touched: HashSet::new(),
            now: unix_now(),
        }
    }

    /// Stat cache hit: only fix the state if the path was missing or pending.
    pub fn record_unchanged(&mut self, conn: &Connection, file: &FileEntry) -> Result<()> {
        self.report.unchanged += 1;
        let Some(cached) = self.cache.get(&file.rel) else {
            return Ok(());
        };
        if cached.disk_path.as_deref().unwrap_or(&file.rel) != file.disk_rel {
            conn.prepare_cached("UPDATE locations SET disk_path = ?2 WHERE path = ?1")?
                .execute(params![file.rel, disk_path(file)])?;
        }
        if cached.state != PRESENT {
            conn.prepare_cached("UPDATE locations SET state = ?2 WHERE path = ?1")?
                .execute(params![file.rel, PRESENT])?;
            if let Some(hash) = cached.hash {
                self.touch_blob(conn, hash)?;
            }
        }
        Ok(())
    }

    /// A cloud placeholder: record the path as pending (its content is not on disk).
    /// A known hash is kept while the stat still matches it (a file that was
    /// dehydrated by the cloud client is still the same content).
    pub fn record_pending(&mut self, conn: &Connection, file: &FileEntry) -> Result<()> {
        self.report.pending += 1;
        let mut hash = None;
        if let Some(cached) = self.cache.get(&file.rel) {
            if cached.state == PENDING && cached.size == file.size && cached.mtime == file.mtime {
                return Ok(());
            }
            if cached.stat_matches(file) {
                hash = cached.hash;
            }
            if let Some(hash) = cached.hash {
                self.touch_blob(conn, hash)?;
            }
        }
        upsert_location(conn, file, hash, file.size, PENDING)?;
        Ok(())
    }

    /// A freshly hashed file.
    pub fn record_hashed(
        &mut self,
        conn: &Connection,
        file: &FileEntry,
        hashed: &Hashed,
    ) -> Result<()> {
        let old_hash = self.cache.get(&file.rel).and_then(|c| c.hash);
        match old_hash {
            Some(old) if old == hashed.hash => {
                // Touched (stat changed) but same content.
                self.report.unchanged += 1;
            }
            Some(old) => {
                self.touch_blob(conn, old)?;
                // The old content still lives at another path (copy, then edit the
                // original): that copy keeps the identity, the edit is new content.
                let elsewhere: Vec<String> = conn
                    .prepare_cached(
                        "SELECT path FROM locations
                         WHERE hash = ?1 AND path != ?2 AND state = 'present'",
                    )?
                    .query_map(params![old, file.rel], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                if elsewhere.iter().any(|p| self.on_disk.contains(p)) {
                    self.report.added += 1;
                    self.ensure_blob(conn, file, hashed, None)?;
                } else {
                    // Known path, new content: the new blob supersedes the old one.
                    self.report.changed += 1;
                    self.ensure_blob(conn, file, hashed, Some(old))?;
                }
            }
            None => self.record_new_path(conn, file, hashed)?,
        }
        upsert_location(conn, file, Some(hashed.hash), hashed.size, PRESENT)?;
        self.touch_blob(conn, hashed.hash)?;
        Ok(())
    }

    /// Content at a path the catalog did not know (or only knew as a placeholder).
    fn record_new_path(
        &mut self,
        conn: &Connection,
        file: &FileEntry,
        hashed: &Hashed,
    ) -> Result<()> {
        let blob_known = conn
            .prepare_cached("SELECT 1 FROM blobs WHERE hash = ?1")?
            .exists([hashed.hash])?;
        if !blob_known {
            self.report.added += 1;
            self.ensure_blob(conn, file, hashed, None)?;
            return Ok(());
        }
        let others: Vec<(String, String)> = conn
            .prepare_cached("SELECT path, state FROM locations WHERE hash = ?1 AND path != ?2")?
            .query_map(params![hashed.hash, file.rel], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        if let Some((old_path, _)) = others
            .iter()
            .find(|(p, _)| !self.on_disk.contains(p) && !self.under_unreadable(p))
        {
            // Same content, old path gone: a rename/move. Identity is the hash, so only
            // the location changes.
            self.report.renamed += 1;
            conn.prepare_cached("DELETE FROM locations WHERE path = ?1")?
                .execute([old_path])?;
            self.cache.remove(old_path);
        } else if others.iter().any(|(_, state)| state == PRESENT) {
            self.report.duplicates += 1;
        } else {
            self.report.added += 1;
        }
        // The blob may predate auto-created items (or its item was deleted).
        self.ensure_blob(conn, file, hashed, None)?;
        Ok(())
    }

    /// Make sure a blob row exists for `hashed` and belongs to an item. A new blob that
    /// supersedes another inherits its item and role; otherwise a new inbox item is made.
    fn ensure_blob(
        &mut self,
        conn: &Connection,
        file: &FileEntry,
        hashed: &Hashed,
        supersedes: Option<ContentHash>,
    ) -> Result<()> {
        let existing: Option<Option<i64>> = conn
            .prepare_cached("SELECT item_id FROM blobs WHERE hash = ?1")?
            .query_row([hashed.hash], |r| r.get(0))
            .optional()?;
        match existing {
            Some(Some(_)) => {}
            Some(None) => {
                let item = self.create_item(conn, file)?;
                conn.prepare_cached("UPDATE blobs SET item_id = ?2 WHERE hash = ?1")?
                    .execute(params![hashed.hash, item])?;
            }
            None => {
                let inherited: Option<(Option<i64>, String, bool)> = match supersedes {
                    Some(old) => conn
                        .prepare_cached(
                            "SELECT item_id, role, preferred FROM blobs WHERE hash = ?1",
                        )?
                        .query_row([old], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                        .optional()?,
                    None => None,
                };
                let (item, role, preferred) = match inherited {
                    Some((Some(item), role, preferred)) => (item, role, preferred),
                    Some((None, role, _)) => (self.create_item(conn, file)?, role, false),
                    None => (self.create_item(conn, file)?, "main".to_owned(), false),
                };
                if preferred {
                    // The new content takes over as the item's preferred file.
                    conn.prepare_cached("UPDATE blobs SET preferred = 0 WHERE hash = ?1")?
                        .execute([supersedes])?;
                }
                conn.prepare_cached(
                    "INSERT INTO blobs(hash, size, media_type, item_id, role, supersedes,
                       first_seen, preferred)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )?
                .execute(params![
                    hashed.hash,
                    hashed.size,
                    hashed.media_type,
                    item,
                    role,
                    supersedes,
                    self.now,
                    preferred
                ])?;
            }
        }
        Ok(())
    }

    fn create_item(&mut self, conn: &Connection, file: &FileEntry) -> Result<i64> {
        conn.prepare_cached("INSERT INTO items(uid, title) VALUES (?1, ?2)")?
            .execute(params![
                uuid::Uuid::new_v4().to_string(),
                title_from_path(&file.rel)
            ])?;
        let id = conn.last_insert_rowid();
        self.touched.insert(id);
        Ok(id)
    }

    /// Mark the item owning `hash` (if any) for a search-text refresh.
    fn touch_blob(&mut self, conn: &Connection, hash: ContentHash) -> Result<()> {
        let item: Option<Option<i64>> = conn
            .prepare_cached("SELECT item_id FROM blobs WHERE hash = ?1")?
            .query_row([hash], |r| r.get(0))
            .optional()?;
        if let Some(Some(item)) = item {
            self.touched.insert(item);
        }
        Ok(())
    }

    /// Whether `path` lies under a folder that could not be listed.
    fn under_unreadable(&self, path: &str) -> bool {
        self.unreadable
            .iter()
            .any(|dir| path.starts_with(dir.as_str()) && path[dir.len()..].starts_with('/'))
    }

    /// Mark known locations that are no longer on disk as missing. Paths under folders
    /// that could not be listed are left alone, and so is everything when most of the
    /// library vanished at once (unless `allow_mass` is set). Paths the current rules
    /// exclude (`excluded`) are not missing: their rows are dropped and counted in
    /// `ScanReport::excluded`, and they do not count towards a mass vanish.
    pub fn mark_missing(
        &mut self,
        conn: &Connection,
        allow_mass: bool,
        excluded: &dyn Fn(&str) -> bool,
    ) -> Result<()> {
        let mut gone: Vec<(String, Option<ContentHash>)> = Vec::new();
        let mut dropped: Vec<(String, Option<ContentHash>)> = Vec::new();
        for (path, cached) in &self.cache {
            if self.on_disk.contains(path) || self.under_unreadable(path) {
                continue;
            }
            if excluded(path) {
                dropped.push((path.clone(), cached.hash));
            } else if cached.state != MISSING {
                gone.push((path.clone(), cached.hash));
            }
        }
        let dropped_present = dropped
            .iter()
            .filter(|(path, _)| self.cache.get(path).is_some_and(|c| c.state == PRESENT))
            .count();
        let mut delete = conn.prepare_cached("DELETE FROM locations WHERE path = ?1")?;
        for (path, hash) in dropped {
            delete.execute([&path])?;
            self.report.excluded += 1;
            if let Some(hash) = hash {
                self.touch_blob(conn, hash)?;
            }
        }
        drop(delete);
        self.report.vanished = gone.len();
        let known = self.cache.values().filter(|c| c.state == PRESENT).count() - dropped_present;
        if !allow_mass && gone.len() >= super::MASS_VANISH_MIN && gone.len() * 2 > known {
            self.report.suspicious_vanish = true;
            return Ok(());
        }
        let mut update = conn.prepare_cached("UPDATE locations SET state = ?2 WHERE path = ?1")?;
        for (path, hash) in gone {
            update.execute(params![path, MISSING])?;
            self.report.removed += 1;
            if let Some(hash) = hash {
                self.touch_blob(conn, hash)?;
            }
        }
        Ok(())
    }

    /// Rebuild search rows for items touched since the last flush.
    pub fn flush_fts(&mut self, conn: &Connection) -> Result<()> {
        catalog::refresh_fts(conn, self.touched.drain())
    }
}

/// `locations.disk_path` for a file: `None` when it equals the catalog path.
fn disk_path(file: &FileEntry) -> Option<&str> {
    (file.disk_rel != file.rel).then_some(file.disk_rel.as_str())
}

fn upsert_location(
    conn: &Connection,
    file: &FileEntry,
    hash: Option<ContentHash>,
    size: u64,
    state: &str,
) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO locations(path, hash, size, mtime, file_key, state, disk_path)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(path) DO UPDATE SET hash = excluded.hash, size = excluded.size,
           mtime = excluded.mtime, file_key = excluded.file_key, state = excluded.state,
           disk_path = excluded.disk_path",
    )?
    .execute(params![
        file.rel,
        hash,
        size,
        file.mtime,
        file.file_key,
        state,
        disk_path(file)
    ])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_cleaned() {
        assert_eq!(title_from_path("A/Saga_v01.cbz"), "Saga v01");
        assert_eq!(
            title_from_path("x/Player.s.Handbook.2014.pdf"),
            "Player s Handbook 2014"
        );
        assert_eq!(title_from_path("  spaced  name .pdf"), "spaced name");
        assert_eq!(title_from_path("_.pdf"), "_.pdf");
        assert_eq!(title_from_path("noext"), "noext");
    }
}
