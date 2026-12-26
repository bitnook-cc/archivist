//! Writing scan results to the catalog: blobs, locations, auto-created items, and the
//! rename / duplicate / content-change rules of design §4.1.
//!
//! **Placeholder items.** An online-only cloud file that was never read has no content
//! (no blob), but it still gets an item so the library looks complete: the item is
//! linked through `locations.item_id` (NULL on every location with a hash). When a
//! later scan finds the file downloaded and hashes it, the new blob joins that same
//! item (uid, place, fields and reading status kept); if the content turns out to be
//! known already, the placeholder item is merged into the item owning it, but only
//! when the placeholder item consists of that placeholder alone (review C22). A
//! placeholder that stood for an item with other content (a known file that went
//! online-only and came back holding something else) is re-attached on its own: that
//! item and its blobs stay where they are.
//!
//! **Content changes are decided last** (review C23). A known path whose content
//! changed is recorded only after every other file of the scan, so "does the old
//! content still live at another path?" also sees copies found in this same scan,
//! whatever their names.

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
/// A known path the current `[scan]` rules leave out (review C29): not missing, and
/// its item keeps every decision; an item with only such paths is hidden.
pub(crate) const EXCLUDED: &str = "excluded";

/// A `locations` row as loaded at the start of a scan (the stat cache).
#[derive(Debug, Clone)]
pub(crate) struct Cached {
    pub hash: Option<ContentHash>,
    pub size: u64,
    pub mtime: i64,
    pub file_key: Option<String>,
    pub state: String,
    pub disk_path: Option<String>,
    /// Placeholder item of a location without content (see the module docs).
    pub item_id: Option<i64>,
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
    let mut stmt = conn.prepare(
        "SELECT path, hash, size, mtime, file_key, state, disk_path, item_id FROM locations",
    )?;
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
                item_id: r.get(7)?,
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
    /// Known paths with new content, held back until every other file is recorded
    /// (see the module docs); `None` once they are being recorded.
    deferred: Option<Vec<(FileEntry, Hashed)>>,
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
            deferred: Some(Vec::new()),
        }
    }

    /// Record the content changes held back by [`Recorder::record_hashed`], now that
    /// every other file of the scan is in the catalog. Call once, after the last batch.
    pub fn record_deferred(&mut self, conn: &Connection) -> Result<()> {
        let deferred = self.deferred.take().unwrap_or_default();
        for (file, hashed) in &deferred {
            self.record_hashed(conn, file, hashed)?;
        }
        Ok(())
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
        // A row recorded while the file was online-only may lack its file key: store
        // it now, so the rename shortcut can tell files apart (review C33).
        if cached.file_key.is_none() && file.file_key.is_some() {
            conn.prepare_cached("UPDATE locations SET file_key = ?2 WHERE path = ?1")?
                .execute(params![file.rel, file.file_key])?;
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
    /// dehydrated by the cloud client is still the same content). A file whose content
    /// is not known gets a placeholder item (titled from its name), or keeps the one it
    /// has; a known file that changed while online-only stays with its item.
    pub fn record_pending(&mut self, conn: &Connection, file: &FileEntry) -> Result<()> {
        self.report.pending += 1;
        let mut hash = None;
        let mut item = None;
        if let Some(cached) = self.cache.get(&file.rel).cloned() {
            if cached.state == PENDING
                && cached.size == file.size
                && cached.mtime == file.mtime
                && (cached.hash.is_some() || cached.item_id.is_some())
            {
                self.note_online_only(file, cached.hash);
                return Ok(());
            }
            if cached.stat_matches(file) {
                hash = cached.hash;
            }
            if hash.is_none() {
                item = match (cached.item_id, cached.hash) {
                    (Some(item), _) => Some(item),
                    (None, Some(old)) => blob_item(conn, old)?,
                    (None, None) => None,
                };
            }
            if let Some(hash) = cached.hash {
                self.touch_blob(conn, hash)?;
            }
        }
        if hash.is_none() && item.is_none() {
            item = Some(self.create_item(conn, file)?);
        }
        if let Some(item) = item {
            self.touched.insert(item);
        }
        upsert_location(conn, file, hash, file.size, PENDING, item)?;
        self.note_online_only(file, hash);
        Ok(())
    }

    /// A new placeholder path whose stat matches a vanished placeholder of `item` at
    /// `old_path`: the file was renamed or moved while online-only. The item follows.
    pub fn record_pending_moved(
        &mut self,
        conn: &Connection,
        file: &FileEntry,
        old_path: &str,
        item: i64,
    ) -> Result<()> {
        self.report.pending += 1;
        self.report.renamed += 1;
        conn.prepare_cached("DELETE FROM locations WHERE path = ?1")?
            .execute([old_path])?;
        self.cache.remove(old_path);
        upsert_location(conn, file, None, file.size, PENDING, Some(item))?;
        self.touched.insert(item);
        self.note_online_only(file, None);
        Ok(())
    }

    /// Count an online-only file that was never read (no known content).
    fn note_online_only(&mut self, file: &FileEntry, hash: Option<ContentHash>) {
        if hash.is_some() {
            return;
        }
        self.report.online_only += 1;
        if self.report.online_only_paths.len() < super::ONLINE_ONLY_PATHS {
            self.report.online_only_paths.push(file.rel.clone());
        }
    }

    /// A freshly hashed file.
    pub fn record_hashed(
        &mut self,
        conn: &Connection,
        file: &FileEntry,
        hashed: &Hashed,
    ) -> Result<()> {
        let old_hash = self.cache.get(&file.rel).and_then(|c| c.hash);
        if let (Some(deferred), Some(old)) = (self.deferred.as_mut(), old_hash) {
            if old != hashed.hash {
                deferred.push((file.clone(), hashed.clone()));
                return Ok(());
            }
        }
        // An online-only file that was never read, now downloaded.
        let mut placeholder = self
            .cache
            .get(&file.rel)
            .filter(|c| c.hash.is_none())
            .and_then(|c| c.item_id);
        if let Some(item) = placeholder {
            if !placeholder_alone(conn, item, &file.rel)?
                && self.has_live_content(conn, item, &file.rel)?
            {
                // The placeholder stood for an item whose content still lives at
                // another path: only this location changes owner (review C22).
                self.touched.insert(item);
                placeholder = None;
            }
        }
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
                    self.ensure_blob(conn, file, hashed, None, None)?;
                } else {
                    // Known path, new content: the new blob supersedes the old one.
                    self.report.changed += 1;
                    self.ensure_blob(conn, file, hashed, Some(old), None)?;
                }
            }
            None => self.record_new_path(conn, file, hashed, placeholder)?,
        }
        upsert_location(conn, file, Some(hashed.hash), hashed.size, PRESENT, None)?;
        self.touch_blob(conn, hashed.hash)?;
        Ok(())
    }

    /// Content at a path the catalog did not know (or only knew as a placeholder, whose
    /// item is `placeholder`).
    fn record_new_path(
        &mut self,
        conn: &Connection,
        file: &FileEntry,
        hashed: &Hashed,
        placeholder: Option<i64>,
    ) -> Result<()> {
        let blob_known = conn
            .prepare_cached("SELECT 1 FROM blobs WHERE hash = ?1")?
            .exists([hashed.hash])?;
        if placeholder.is_some() {
            self.report.hydrated += 1;
        }
        if !blob_known {
            if placeholder.is_none() {
                self.report.added += 1;
            }
            self.ensure_blob(conn, file, hashed, None, placeholder)?;
            return Ok(());
        }
        // Excluded paths are never walked, so they are not evidence of a rename.
        let others: Vec<(String, String)> = conn
            .prepare_cached(
                "SELECT path, state FROM locations
                 WHERE hash = ?1 AND path != ?2 AND state != 'excluded'",
            )?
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
        } else if placeholder.is_none() {
            self.report.added += 1;
        }
        // The blob may predate auto-created items (or its item was deleted).
        self.ensure_blob(conn, file, hashed, None, placeholder)?;
        Ok(())
    }

    /// Make sure a blob row exists for `hashed` and belongs to an item. A new blob that
    /// supersedes another inherits its item and role; one that arrives for a
    /// placeholder item joins it (or, when the content already has an item, the
    /// placeholder item is merged into that one); otherwise a new inbox item is made.
    fn ensure_blob(
        &mut self,
        conn: &Connection,
        file: &FileEntry,
        hashed: &Hashed,
        supersedes: Option<ContentHash>,
        placeholder: Option<i64>,
    ) -> Result<()> {
        let existing: Option<Option<i64>> = conn
            .prepare_cached("SELECT item_id FROM blobs WHERE hash = ?1")?
            .query_row([hashed.hash], |r| r.get(0))
            .optional()?;
        match existing {
            Some(Some(owner)) => {
                if let Some(from) = placeholder.filter(|&p| p != owner) {
                    if placeholder_alone(conn, from, &file.rel)? {
                        merge_placeholder(conn, from, owner, hashed.hash)?;
                        self.touched.remove(&from);
                    } else {
                        // The item has other content: keep it, only this path joins
                        // the content's owner (review C22).
                        self.touched.insert(from);
                    }
                    self.touched.insert(owner);
                }
            }
            Some(None) => {
                let item = match placeholder {
                    Some(item) => item,
                    None => self.create_item(conn, file)?,
                };
                conn.prepare_cached("UPDATE blobs SET item_id = ?2 WHERE hash = ?1")?
                    .execute(params![hashed.hash, item])?;
                if placeholder.is_some() {
                    flush_placeholder_signals(conn, item, hashed.hash)?;
                    self.touched.insert(item);
                }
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
                let (item, role, preferred) = match (inherited, placeholder) {
                    (Some((Some(item), role, preferred)), _) => (item, role, preferred),
                    (_, Some(item)) => (item, "main".to_owned(), false),
                    (Some((None, role, _)), None) => (self.create_item(conn, file)?, role, false),
                    (None, None) => (self.create_item(conn, file)?, "main".to_owned(), false),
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
                if placeholder == Some(item) {
                    flush_placeholder_signals(conn, item, hashed.hash)?;
                    self.touched.insert(item);
                }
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

    /// Mark the item of a cached location (by its content, or its placeholder item).
    fn touch_cached(
        &mut self,
        conn: &Connection,
        hash: Option<ContentHash>,
        item: Option<i64>,
    ) -> Result<()> {
        if let Some(hash) = hash {
            self.touch_blob(conn, hash)?;
        }
        if let Some(item) = item {
            self.touched.insert(item);
        }
        Ok(())
    }

    /// Whether `item` has content at a present path found on disk in this scan, other
    /// than `path`.
    fn has_live_content(&self, conn: &Connection, item: i64, path: &str) -> Result<bool> {
        let paths: Vec<String> = conn
            .prepare_cached(
                "SELECT l.path FROM blobs b JOIN locations l ON l.hash = b.hash
                 WHERE b.item_id = ?1 AND l.state = 'present' AND l.path != ?2",
            )?
            .query_map(params![item, path], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(paths.iter().any(|p| self.on_disk.contains(p)))
    }

    /// Whether `path` lies under a folder that could not be listed.
    pub(crate) fn under_unreadable(&self, path: &str) -> bool {
        self.unreadable
            .iter()
            .any(|dir| path.starts_with(dir.as_str()) && path[dir.len()..].starts_with('/'))
    }

    /// Mark known locations that are no longer on disk as missing. Paths under folders
    /// that could not be listed are left alone, and so is everything when most of the
    /// library vanished at once (unless `allow_mass` is set). Paths the current rules
    /// exclude (`excluded`) are not missing: they are marked excluded (counted in
    /// `ScanReport::excluded`), keep their item and its decisions, and do not count
    /// towards a mass vanish. An item left with excluded paths only is hidden from
    /// lists and counts, and comes back when the rule is removed (review C29).
    pub fn mark_missing(
        &mut self,
        conn: &Connection,
        allow_mass: bool,
        excluded: &dyn Fn(&str) -> bool,
    ) -> Result<()> {
        type Row = (String, Option<ContentHash>, Option<i64>);
        let mut gone: Vec<Row> = Vec::new();
        let mut dropped: Vec<Row> = Vec::new();
        // Excluded earlier, included again, but no longer there.
        let mut stale: Vec<Row> = Vec::new();
        // Rows that were live (present or online-only): the population of the
        // mass-vanish ratio, on both sides (review C30).
        let live = |state: &str| state == PRESENT || state == PENDING;
        let mut known = 0usize;
        for (path, cached) in &self.cache {
            let in_scope = !excluded(path);
            if live(&cached.state) && in_scope {
                known += 1;
            }
            if self.on_disk.contains(path) || self.under_unreadable(path) {
                continue;
            }
            let row = (path.clone(), cached.hash, cached.item_id);
            if !in_scope {
                if cached.state != EXCLUDED {
                    dropped.push(row);
                }
            } else if cached.state == EXCLUDED {
                stale.push(row);
            } else if live(&cached.state) {
                gone.push(row);
            }
        }
        let mut update = conn.prepare_cached("UPDATE locations SET state = ?2 WHERE path = ?1")?;
        let mut hidden_candidates = Vec::new();
        for (path, hash, item) in dropped {
            update.execute(params![path, EXCLUDED])?;
            self.report.excluded += 1;
            self.touch_cached(conn, hash, item)?;
            match (hash, item) {
                (_, Some(item)) => hidden_candidates.push(item),
                (Some(hash), None) => hidden_candidates.extend(blob_item(conn, hash)?),
                (None, None) => {}
            }
        }
        for (path, hash, item) in stale {
            update.execute(params![path, MISSING])?;
            self.touch_cached(conn, hash, item)?;
        }
        drop(update);
        // An item now hidden keeps its place and fields, but not a pending suggestion
        // (Review would otherwise list it, and "accept all" accept it).
        for item in hidden_candidates {
            if item_excluded(conn, item)? {
                conn.prepare_cached("DELETE FROM suggestions WHERE item_id = ?1")?
                    .execute([item])?;
            }
        }
        self.report.vanished = gone.len();
        if !allow_mass && gone.len() >= super::MASS_VANISH_MIN && gone.len() * 2 > known {
            self.report.suspicious_vanish = true;
            return Ok(());
        }
        let mut update = conn.prepare_cached("UPDATE locations SET state = ?2 WHERE path = ?1")?;
        for (path, hash, item) in gone {
            update.execute(params![path, MISSING])?;
            self.report.removed += 1;
            self.touch_cached(conn, hash, item)?;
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

/// Write a location row; `item` is the placeholder item of a location without content
/// (always `None` when `hash` is known).
fn upsert_location(
    conn: &Connection,
    file: &FileEntry,
    hash: Option<ContentHash>,
    size: u64,
    state: &str,
    item: Option<i64>,
) -> Result<()> {
    let item = if hash.is_some() { None } else { item };
    conn.prepare_cached(
        "INSERT INTO locations(path, hash, size, mtime, file_key, state, disk_path, item_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(path) DO UPDATE SET hash = excluded.hash, size = excluded.size,
           mtime = excluded.mtime, file_key = excluded.file_key, state = excluded.state,
           disk_path = excluded.disk_path, item_id = excluded.item_id",
    )?
    .execute(params![
        file.rel,
        hash,
        size,
        file.mtime,
        file.file_key,
        state,
        disk_path(file),
        item
    ])?;
    Ok(())
}

/// Whether every path of `item` is excluded by the scan rules (and it has one).
fn item_excluded(conn: &Connection, item: i64) -> Result<bool> {
    Ok(conn
        .prepare_cached(concat!(
            "SELECT 1 WHERE ?1 IN (",
            crate::excluded_items_sql!(),
            ")"
        ))?
        .exists([item])?)
}

/// Whether placeholder item `item` consists of the placeholder at `path` alone: no
/// content, no other path.
fn placeholder_alone(conn: &Connection, item: i64, path: &str) -> Result<bool> {
    Ok(!conn
        .prepare_cached(
            "SELECT 1 FROM blobs WHERE item_id = ?1
             UNION ALL SELECT 1 FROM locations WHERE item_id = ?1 AND path != ?2",
        )?
        .exists(params![item, path])?)
}

/// The item owning blob `hash`, if any.
fn blob_item(conn: &Connection, hash: ContentHash) -> Result<Option<i64>> {
    Ok(conn
        .prepare_cached("SELECT item_id FROM blobs WHERE hash = ?1")?
        .query_row([hash], |r| r.get::<_, Option<i64>>(0))
        .optional()?
        .flatten())
}

/// Move the user signals kept for placeholder item `item` onto its content `hash`.
pub(crate) fn flush_placeholder_signals(
    conn: &Connection,
    item: i64,
    hash: ContentHash,
) -> Result<()> {
    let signals: Vec<crate::extract::Signal> = conn
        .prepare_cached(
            "SELECT key, value FROM placeholder_signals WHERE item_id = ?1 ORDER BY rowid",
        )?
        .query_map([item], |r| {
            Ok(crate::extract::Signal::new(
                crate::extract::SOURCE_USER,
                &r.get::<_, String>(0)?,
                &r.get::<_, String>(1)?,
                1.0,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if !signals.is_empty() {
        crate::extract::insert_signals(conn, hash, &signals)?;
        conn.prepare_cached("DELETE FROM placeholder_signals WHERE item_id = ?1")?
            .execute([item])?;
    }
    Ok(())
}

/// The content of placeholder item `from` turned out to be `hash`, which already
/// belongs to item `into`: keep `into` and fold `from` into it. When `into` is still
/// undecided and the user already decided about `from` (placed it, marked it read),
/// those decisions carry over; `from`'s uid redirects to `into`.
fn merge_placeholder(conn: &Connection, from: i64, into: i64, hash: ContentHash) -> Result<()> {
    type Decision = (String, String, String, String, Option<String>, String);
    let row = |id: i64| -> Result<Decision> {
        Ok(conn
            .prepare_cached(
                "SELECT title, fields, reading, status, assigned_by, grouping
                 FROM items WHERE id = ?1",
            )?
            .query_row([id], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?)
    };
    let (title, fields, reading, status, assigned_by, grouping) = row(from)?;
    let (_, _, into_reading, into_status, into_assigned, _) = row(into)?;
    let decided = |status: &str, assigned: &Option<String>| {
        assigned.is_some() || matches!(status, "accepted" | "filed")
    };
    if decided(&status, &assigned_by) && !decided(&into_status, &into_assigned) {
        // A placeholder was never moved, so it is at most accepted.
        let status = if status == "filed" {
            "accepted"
        } else {
            status.as_str()
        };
        conn.prepare_cached(
            "UPDATE items SET title = ?2, fields = ?3, status = ?4,
               assigned_by = ?5, grouping = ?6 WHERE id = ?1",
        )?
        .execute(params![into, title, fields, status, assigned_by, grouping])?;
        conn.prepare_cached("DELETE FROM suggestions WHERE item_id = ?1")?
            .execute([into])?;
        let place: Vec<i64> = crate::ontology::item_path(conn, from)?
            .iter()
            .map(|n| n.id)
            .collect();
        crate::ontology::set_item_path(conn, into, &place, crate::extract::SOURCE_USER)?;
        flush_placeholder_signals(conn, from, hash)?;
    }
    if into_reading == "unmarked" && reading != "unmarked" {
        conn.prepare_cached("UPDATE items SET reading = ?2 WHERE id = ?1")?
            .execute(params![into, reading])?;
    }
    conn.prepare_cached(
        "INSERT OR IGNORE INTO item_tags(item_id, node_id, source, state, added)
         SELECT ?2, node_id, source, state, added FROM item_tags WHERE item_id = ?1
           AND node_id NOT IN (SELECT n.id FROM nodes n JOIN node_types ty ON ty.id = n.type_id
                               WHERE ty.hierarchical)",
    )?
    .execute(params![from, into])?;
    crate::review::join_items(conn, into, &[from], &HashMap::new(), None)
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
