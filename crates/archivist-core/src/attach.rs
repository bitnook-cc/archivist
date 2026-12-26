//! Late files of decided items, for review (review C9).
//!
//! Analysis joins a file that appears later in a product folder (a map pack next to
//! an accepted adventure) to its product. Two cases are shown in review:
//!
//! - **added**: the product was grouped automatically, so the file was joined right
//!   away. Review says "added to …"; *keep* acknowledges it, *undo* splits the file off
//!   into an item of its own (grouped by hand, so it is not joined again).
//! - **offered**: the product was grouped by hand (`grouping = 'user'`), which
//!   analysis never changes on its own. Review asks "add to …?"; *keep* joins the
//!   file, *undo* keeps it separate (its item becomes grouped by hand, so it is not
//!   offered again).
//!
//! Rows live in `attachments` (one per file) until the user decides; analysis drops the
//! ones that no longer apply.

use crate::{catalog, hash::ContentHash, review::join_items, Catalog, Error, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::HashMap;

/// Joined without review; shown with an undo.
pub const ADDED: &str = "added";
/// Waiting for the user: the product was grouped by hand.
pub const OFFERED: &str = "offered";

/// A late file of an item, waiting in review.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Attachment {
    pub hash: ContentHash,
    /// The file's first present path.
    pub path: String,
    /// [`ADDED`] or [`OFFERED`].
    pub state: String,
    /// `extra`, `alt-format` or `page` (a late image of a folder of images).
    pub role: String,
    /// The item it was added to (or is offered for).
    pub item_uid: String,
    pub item_title: String,
    /// For an offered file: the item it belongs to meanwhile.
    pub file_item_uid: Option<String>,
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Record that analysis joined `hash` into the decided item `item`.
pub(crate) fn record_added(
    conn: &Connection,
    hash: ContentHash,
    item: i64,
    role: &str,
) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO attachments(hash, item_id, role, state, created) VALUES (?1, ?2, ?3, 'added', ?4)
         ON CONFLICT(hash) DO UPDATE SET item_id = excluded.item_id, role = excluded.role,
           state = 'added', created = excluded.created",
    )?
    .execute(params![hash, item, role, unix_now()])?;
    Ok(())
}

/// Offer `hash` to the item `item`, grouped by hand (kept if already offered).
pub(crate) fn record_offered(
    conn: &Connection,
    hash: ContentHash,
    item: i64,
    role: &str,
) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO attachments(hash, item_id, role, state, created) VALUES (?1, ?2, ?3, 'offered', ?4)
         ON CONFLICT(hash) DO UPDATE SET item_id = excluded.item_id, role = excluded.role
         WHERE attachments.state = 'offered'",
    )?
    .execute(params![hash, item, role, unix_now()])?;
    Ok(())
}

/// Rows (alias `a`, with the file's blob `b` and its item `i`) that no longer apply:
/// an added file that left its item, an offered one that joined it, was decided on its
/// own or was grouped by hand meanwhile.
const STALE: &str = "b.item_id IS NULL
    OR (a.state = 'added' AND b.item_id <> a.item_id)
    OR (a.state = 'offered' AND (b.item_id = a.item_id
          OR i.grouping <> 'auto' OR i.status NOT IN ('inbox', 'proposed', 'kept')
          OR i.assigned_by IS NOT NULL))";

/// Drop the rows that no longer apply (see [`STALE`]).
pub(crate) fn prune(conn: &Connection) -> Result<usize> {
    Ok(conn.execute(
        &format!(
            "DELETE FROM attachments WHERE hash IN (
               SELECT a.hash FROM attachments a
               LEFT JOIN blobs b ON b.hash = a.hash
               LEFT JOIN items i ON i.id = b.item_id
               WHERE {STALE})"
        ),
        [],
    )?)
}

impl Catalog {
    /// Late files waiting in review, oldest first. Reads only (the app lists them
    /// on its read-only connection): rows that no longer apply are skipped here and
    /// dropped by the next analysis or decision.
    pub fn attachments_list(&self) -> Result<Vec<Attachment>> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT a.hash, (SELECT min(path) FROM locations l WHERE l.hash = a.hash
                             AND l.state = 'present'),
                    a.state, a.role, t.uid, t.title,
                    CASE WHEN a.state = 'offered' THEN i.uid END
             FROM attachments a
             JOIN items t ON t.id = a.item_id
             LEFT JOIN blobs b ON b.hash = a.hash
             LEFT JOIN items i ON i.id = b.item_id
             WHERE NOT ({STALE})
             ORDER BY a.created, a.hash"
        ))?;
        let rows = stmt.query_map([], |r| {
            Ok(Attachment {
                hash: r.get(0)?,
                path: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                state: r.get(2)?,
                role: r.get(3)?,
                item_uid: r.get(4)?,
                item_title: r.get(5)?,
                file_item_uid: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Decide on a late file. `keep`: an added file stays, an offered one is joined.
    /// Otherwise an added file is split off into an item of its own and an offered one
    /// stays separate; both are then grouped by hand, so analysis leaves them alone.
    /// Returns the uid of the item the file belongs to afterwards.
    pub fn attachment_decide(&mut self, hash: &ContentHash, keep: bool) -> Result<String> {
        let tx = self.conn_mut().transaction()?;
        prune(&tx)?;
        let row: Option<(i64, String, String)> = tx
            .query_row(
                "SELECT item_id, role, state FROM attachments WHERE hash = ?1",
                [hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((target, role, state)) = row else {
            return Err(Error::Conflict(
                "this file is no longer waiting for a decision".into(),
            ));
        };
        let file_item: i64 =
            tx.query_row("SELECT item_id FROM blobs WHERE hash = ?1", [hash], |r| {
                r.get(0)
            })?;
        let owner = match (state.as_str(), keep) {
            (ADDED, true) => target,
            (ADDED, false) => split_off(&tx, target, hash)?,
            (_, true) => {
                let roles = HashMap::from([(*hash, role.as_str())]);
                join_items(&tx, target, &[file_item], &roles, None)?;
                target
            }
            (_, false) => {
                tx.execute(
                    "UPDATE items SET grouping = 'user' WHERE id = ?1",
                    [file_item],
                )?;
                file_item
            }
        };
        tx.execute("DELETE FROM attachments WHERE hash = ?1", [hash])?;
        let uid: String =
            tx.query_row("SELECT uid FROM items WHERE id = ?1", [owner], |r| r.get(0))?;
        tx.commit()?;
        Ok(uid)
    }
}

/// Move `hash` out of `item` into a new undecided item grouped by hand. `item` keeps
/// its grouping (it is still the product analysis made).
fn split_off(conn: &Connection, item: i64, hash: &ContentHash) -> Result<i64> {
    let path: Option<String> = conn
        .query_row(
            "SELECT min(path) FROM locations WHERE hash = ?1",
            [hash],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let title = path
        .as_deref()
        .map(crate::scan::title_from_path)
        .unwrap_or_else(|| hash.short(12));
    conn.execute(
        "INSERT INTO items(uid, title, grouping) VALUES (?1, ?2, 'user')",
        params![uuid::Uuid::new_v4().to_string(), title],
    )?;
    let new_id = conn.last_insert_rowid();
    conn.execute(
        "UPDATE blobs SET item_id = ?2, role = 'main', preferred = 1 WHERE hash = ?1",
        params![hash, new_id],
    )?;
    // The item keeps a preferred file (the split one was not, unless it was alone).
    let has_preferred: bool = conn.query_row(
        "SELECT count(*) > 0 FROM blobs WHERE item_id = ?1 AND preferred = 1",
        [item],
        |r| r.get(0),
    )?;
    if !has_preferred {
        conn.execute(
            "UPDATE blobs SET preferred = 1, role = 'main' WHERE hash = (
               SELECT hash FROM blobs WHERE item_id = ?1 ORDER BY role = 'main' DESC, hash
               LIMIT 1)",
            [item],
        )?;
    }
    catalog::refresh_fts(conn, [item, new_id])?;
    Ok(new_id)
}
