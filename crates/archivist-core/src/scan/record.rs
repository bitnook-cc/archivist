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
}

impl Cached {
    /// Whether the file on disk still has the stat this row was hashed with.
    pub fn stat_matches(&self, file: &FileEntry) -> bool {
        self.size == file.size
            && self.mtime == file.mtime
            && match (&self.file_key, &file.file_key) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
    }
}

/// Load every location, keyed by path.
pub(crate) fn load_locations(conn: &Connection) -> Result<HashMap<String, Cached>> {
    let mut stmt =
        conn.prepare("SELECT path, hash, size, mtime, file_key, state FROM locations")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            Cached {
                hash: r.get(1)?,
                size: r.get(2)?,
                mtime: r.get(3)?,
                file_key: r.get(4)?,
                state: r.get(5)?,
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
        report: &'a mut ScanReport,
    ) -> Self {
        Recorder {
            cache,
            on_disk,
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
        if cached.state != PRESENT {
            conn.prepare_cached("UPDATE locations SET state = ?2 WHERE path = ?1")?
                .execute(params![file.rel, PRESENT])?;
            if let Some(hash) = cached.hash {
                self.touch_blob(conn, hash)?;
            }
        }
        Ok(())
    }

    /// A cloud placeholder: record the path as pending, without content.
    pub fn record_pending(&mut self, conn: &Connection, file: &FileEntry) -> Result<()> {
        self.report.pending += 1;
        if let Some(cached) = self.cache.get(&file.rel) {
            if cached.state == PENDING && cached.size == file.size && cached.mtime == file.mtime {
                return Ok(());
            }
            if let Some(hash) = cached.hash {
                self.touch_blob(conn, hash)?;
            }
        }
        upsert_location(conn, file, None, file.size, PENDING)?;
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
                // Known path, new content: the new blob supersedes the old one.
                self.report.changed += 1;
                self.touch_blob(conn, old)?;
                self.ensure_blob(conn, file, hashed, Some(old))?;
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
        if let Some((old_path, _)) = others.iter().find(|(p, _)| !self.on_disk.contains(p)) {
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
                let inherited: Option<(Option<i64>, String)> = match supersedes {
                    Some(old) => conn
                        .prepare_cached("SELECT item_id, role FROM blobs WHERE hash = ?1")?
                        .query_row([old], |r| Ok((r.get(0)?, r.get(1)?)))
                        .optional()?,
                    None => None,
                };
                let (item, role) = match inherited {
                    Some((Some(item), role)) => (item, role),
                    Some((None, role)) => (self.create_item(conn, file)?, role),
                    None => (self.create_item(conn, file)?, "main".to_owned()),
                };
                conn.prepare_cached(
                    "INSERT INTO blobs(hash, size, media_type, item_id, role, supersedes, first_seen)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )?
                .execute(params![
                    hashed.hash,
                    hashed.size,
                    hashed.media_type,
                    item,
                    role,
                    supersedes,
                    self.now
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

    /// Mark known locations that are no longer on disk as missing. Paths under folders
    /// that could not be listed are left alone.
    pub fn mark_missing(&mut self, conn: &Connection, unreadable_dirs: &[String]) -> Result<()> {
        let gone: Vec<(String, Option<ContentHash>)> = self
            .cache
            .iter()
            .filter(|(path, cached)| {
                cached.state != MISSING
                    && !self.on_disk.contains(*path)
                    && !unreadable_dirs.iter().any(|dir| {
                        path.starts_with(dir.as_str()) && path[dir.len()..].starts_with('/')
                    })
            })
            .map(|(path, cached)| (path.clone(), cached.hash))
            .collect();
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

fn upsert_location(
    conn: &Connection,
    file: &FileEntry,
    hash: Option<ContentHash>,
    size: u64,
    state: &str,
) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO locations(path, hash, size, mtime, file_key, state)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(path) DO UPDATE SET hash = excluded.hash, size = excluded.size,
           mtime = excluded.mtime, file_key = excluded.file_key, state = excluded.state",
    )?
    .execute(params![
        file.rel,
        hash,
        size,
        file.mtime,
        file.file_key,
        state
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
