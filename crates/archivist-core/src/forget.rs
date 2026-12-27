//! Forgetting files that are gone (design §4.1): a file whose every known location is
//! `missing` is dropped from the catalog with its locations, and an item left without any
//! file is deleted (its reading progress, tags and suggestion with it). Files that are only
//! somewhere else, online-only or left out by the scan rules are never touched, and
//! neither are the files on disk: this only changes what the catalog remembers.

use crate::{
    catalog::{self, Catalog},
    ContentHash, Result,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

/// What [`Catalog::forget_missing`] removed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ForgetReport {
    /// Items deleted because none of their files is left.
    pub items: usize,
    /// Files (and online-only placeholders) forgotten.
    pub files: usize,
}

/// A blob of item `?1` whose locations are all missing.
const GONE: &str = "SELECT b.hash FROM blobs b WHERE b.item_id = ?1
   AND EXISTS (SELECT 1 FROM locations l WHERE l.hash = b.hash AND l.state = 'missing')
   AND NOT EXISTS (SELECT 1 FROM locations l WHERE l.hash = b.hash
                   AND l.state IN ('present', 'pending'))";

impl Catalog {
    /// Forget the missing files of the items `uids` (every item with a missing file when
    /// `None`), and delete the items that have no file left.
    pub fn forget_missing(&mut self, uids: Option<&[&str]>) -> Result<ForgetReport> {
        let tx = self.conn_mut().transaction()?;
        let ids: Vec<i64> = match uids {
            Some(uids) => {
                let mut find = tx.prepare_cached("SELECT id FROM items WHERE uid = ?1")?;
                let mut ids = Vec::new();
                for uid in uids {
                    if let Some(id) = find.query_row([uid], |r| r.get(0)).optional()? {
                        ids.push(id);
                    }
                }
                ids
            }
            None => tx
                .prepare(
                    "SELECT DISTINCT b.item_id FROM blobs b JOIN locations l ON l.hash = b.hash
                     WHERE b.item_id IS NOT NULL AND l.state = 'missing'
                     UNION SELECT item_id FROM locations
                     WHERE item_id IS NOT NULL AND hash IS NULL AND state = 'missing'",
                )?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?,
        };
        let mut report = ForgetReport::default();
        for id in ids {
            let (files, removed) = forget_item(&tx, id)?;
            report.files += files;
            report.items += usize::from(removed);
        }
        if report.items > 0 {
            crate::analyze::prune_proposed(&tx)?;
            crate::ontology::bump_rev(&tx)?;
        }
        tx.commit()?;
        Ok(report)
    }
}

impl Catalog {
    /// Forget every file in the library's additional folder with this prefix (`Movies 2:`),
    /// and delete the items that have no file elsewhere ([`crate::Library::folder_remove`]).
    pub(crate) fn forget_folder(&mut self, prefix: &str) -> Result<ForgetReport> {
        let tx = self.conn_mut().transaction()?;
        let ids = crate::bulk::items_under(&tx, prefix)?;
        // Copies elsewhere keep their file; the others are gone from here.
        tx.execute(
            "UPDATE locations SET state = 'missing' WHERE substr(path, 1, length(?1)) = ?1",
            [format!("{prefix}/")],
        )?;
        let mut report = ForgetReport::default();
        for &id in &ids {
            let (files, removed) = forget_item(&tx, id)?;
            report.files += files;
            report.items += usize::from(removed);
        }
        // What is left of it: second copies, and files the scan rules leave out.
        tx.execute(
            "DELETE FROM locations WHERE substr(path, 1, length(?1)) = ?1",
            [format!("{prefix}/")],
        )?;
        tx.execute(
            "DELETE FROM tag_rules WHERE folder = ?1 OR substr(folder, 1, length(?1) + 1) = ?1 || '/'",
            [prefix],
        )?;
        let left: Vec<i64> = {
            let mut known = tx.prepare_cached("SELECT 1 FROM items WHERE id = ?1")?;
            let mut left = Vec::new();
            for id in ids {
                if known.exists([id])? {
                    left.push(id);
                }
            }
            left
        };
        catalog::refresh_fts(&tx, left)?;
        crate::analyze::prune_proposed(&tx)?;
        crate::ontology::bump_rev(&tx)?;
        tx.commit()?;
        Ok(report)
    }
}

/// Forget item `id`'s missing files: `(files forgotten, item deleted)`.
fn forget_item(tx: &Connection, id: i64) -> Result<(usize, bool)> {
    let gone: Vec<ContentHash> = tx
        .prepare_cached(GONE)?
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let had_preferred = tx
        .prepare_cached("SELECT 1 FROM blobs WHERE item_id = ?1 AND preferred = 1")?
        .exists([id])?;
    let mut files = 0;
    for hash in &gone {
        tx.prepare_cached("UPDATE blobs SET supersedes = NULL WHERE supersedes = ?1")?
            .execute([hash])?;
        // Only missing (or left-out) locations are left for a gone file.
        tx.prepare_cached("DELETE FROM locations WHERE hash = ?1")?
            .execute([hash])?;
        // Its signals, extraction state and pending attachment go with it.
        files += tx
            .prepare_cached("DELETE FROM blobs WHERE hash = ?1")?
            .execute([hash])?;
    }
    // Online-only files that were never read and are gone now.
    files += tx
        .prepare_cached(
            "DELETE FROM locations WHERE item_id = ?1 AND hash IS NULL AND state = 'missing'",
        )?
        .execute([id])?;
    let left = tx
        .prepare_cached(
            "SELECT 1 FROM blobs WHERE item_id = ?1
             UNION ALL SELECT 1 FROM locations WHERE item_id = ?1 LIMIT 1",
        )?
        .exists([id])?;
    if !left {
        tx.prepare_cached("DELETE FROM items_fts WHERE rowid = ?1")?
            .execute([id])?;
        tx.prepare_cached(
            "DELETE FROM item_redirects WHERE new_uid = (SELECT uid FROM items WHERE id = ?1)",
        )?
        .execute([id])?;
        tx.prepare_cached("DELETE FROM items WHERE id = ?1")?
            .execute([id])?;
        return Ok((files, true));
    }
    if files > 0 {
        // The file shown first went: another one of the item's is shown instead.
        if had_preferred {
            tx.prepare_cached(
                "UPDATE blobs SET preferred = 1 WHERE hash = (
                   SELECT hash FROM blobs WHERE item_id = ?1
                   ORDER BY role = 'main' DESC, first_seen, hash LIMIT 1)
                 AND NOT EXISTS (SELECT 1 FROM blobs WHERE item_id = ?1 AND preferred = 1)",
            )?
            .execute(params![id])?;
        }
        catalog::refresh_fts(tx, [id])?;
    }
    Ok((files, false))
}
