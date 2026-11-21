//! Read-side catalog queries for the CLI and the UI: item lists with keyset pagination,
//! item details, duplicates and summary statistics.

use super::Catalog;
use crate::{hash::ContentHash, Error, Result};
use rusqlite::{params, types::Value, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

/// Largest page [`Catalog::items_query`] returns, whatever `limit` asks for.
pub const MAX_PAGE: usize = 1000;

/// Which items to list. All criteria are combined with AND; `None` means "any".
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ItemFilter {
    /// Full-text search over title and paths; every word must match (as a prefix).
    pub text: Option<String>,
    /// Item status: `inbox`, `proposed`, `accepted` or `filed`.
    pub status: Option<String>,
    /// Items under this ontology node (leaf node or any descendant), or tagged with it.
    pub node: Option<i64>,
}

/// Position after the last row of a page; pass it back to get the next page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemCursor {
    /// Title of the last item on the previous page.
    pub title: String,
    /// Id of the last item on the previous page (tie-breaker for equal titles).
    pub id: i64,
}

/// One row of an item list.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemSummary {
    pub id: i64,
    /// Stable id, also used by sidecars.
    pub uid: String,
    pub title: String,
    /// `inbox` | `proposed` | `accepted` | `filed`.
    pub status: String,
    /// Reading status, e.g. `unmarked`.
    pub reading: String,
    /// Deepest hierarchy node the item is assigned to.
    pub leaf_node: Option<i64>,
}

/// A page of items, sorted by title (case-insensitive) then id.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemPage {
    pub items: Vec<ItemSummary>,
    /// Cursor for the next page, `None` on the last page.
    pub next: Option<ItemCursor>,
}

/// An item with all its content.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemDetail {
    pub item: ItemSummary,
    /// Free-form fields (volume, year, isbn, …).
    pub fields: serde_json::Value,
    pub blobs: Vec<BlobInfo>,
}

/// A blob (file content) and where it currently lives.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BlobInfo {
    pub hash: ContentHash,
    pub size: u64,
    pub media_type: String,
    /// `main` | `alt-format` | `supplement` | `extra`.
    pub role: String,
    pub preferred: bool,
    /// Previous content of the same file, if this blob replaced one.
    pub supersedes: Option<ContentHash>,
    /// Unix seconds when the content was first seen.
    pub first_seen: i64,
    pub locations: Vec<LocationInfo>,
}

/// A path holding a blob.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LocationInfo {
    /// Relative to the library root, `/`-separated, NFC.
    pub path: String,
    pub size: u64,
    /// Modification time, nanoseconds since the Unix epoch.
    pub mtime: i64,
    /// `present` | `pending` | `missing`.
    pub state: String,
}

/// Content present at more than one path.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DuplicateGroup {
    pub hash: ContentHash,
    pub size: u64,
    pub media_type: String,
    pub item_uid: Option<String>,
    pub item_title: Option<String>,
    /// All present paths, sorted.
    pub paths: Vec<String>,
}

/// Catalog-wide counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Stats {
    pub items: u64,
    pub items_inbox: u64,
    pub blobs: u64,
    pub locations_present: u64,
    pub locations_pending: u64,
    pub locations_missing: u64,
    /// Bytes on disk: sum over present locations (duplicates counted each time).
    pub total_bytes: u64,
    /// Bytes of distinct present content (duplicates counted once).
    pub unique_bytes: u64,
    /// Number of blobs present at more than one path.
    pub duplicate_groups: u64,
}

const SUMMARY_COLUMNS: &str = "i.id, i.uid, i.title, i.status, i.reading, i.leaf_node";

fn summary_from_row(row: &Row<'_>) -> rusqlite::Result<ItemSummary> {
    Ok(ItemSummary {
        id: row.get(0)?,
        uid: row.get(1)?,
        title: row.get(2)?,
        status: row.get(3)?,
        reading: row.get(4)?,
        leaf_node: row.get(5)?,
    })
}

/// Turn free text into a safe FTS5 query: every word quoted and prefix-matched.
fn fts_query(text: &str) -> Option<String> {
    let terms: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| format!("\"{word}\"*"))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

impl Catalog {
    /// List items matching `filter`, sorted by title (case-insensitive) then id.
    /// Pass the previous page's `next` as `after` to continue; pages are stable under
    /// concurrent inserts (keyset pagination, no OFFSET).
    pub fn items_query(
        &self,
        filter: &ItemFilter,
        after: Option<&ItemCursor>,
        limit: usize,
    ) -> Result<ItemPage> {
        let limit = limit.clamp(1, MAX_PAGE);
        let mut sql = format!("SELECT {SUMMARY_COLUMNS} FROM items i WHERE 1");
        let mut args: Vec<Value> = Vec::new();

        if let Some(query) = filter.text.as_deref().and_then(fts_query) {
            args.push(Value::Text(query));
            sql += &format!(
                " AND i.id IN (SELECT rowid FROM items_fts WHERE items_fts MATCH ?{})",
                args.len()
            );
        }
        if let Some(status) = &filter.status {
            args.push(Value::Text(status.clone()));
            sql += &format!(" AND i.status = ?{}", args.len());
        }
        if let Some(node) = filter.node {
            args.push(Value::Integer(node));
            let n = args.len();
            sql += &format!(
                " AND i.id IN (
                    WITH RECURSIVE sub(id) AS (
                      SELECT ?{n} UNION SELECT c.id FROM nodes c JOIN sub ON c.parent_id = sub.id)
                    SELECT x.id FROM items x WHERE x.leaf_node IN (SELECT id FROM sub)
                    UNION SELECT t.item_id FROM item_tags t WHERE t.node_id = ?{n})"
            );
        }
        if let Some(cursor) = after {
            args.push(Value::Text(cursor.title.clone()));
            let t = args.len();
            args.push(Value::Integer(cursor.id));
            let id = args.len();
            sql += &format!(
                " AND (i.title COLLATE NOCASE > ?{t}
                       OR (i.title COLLATE NOCASE = ?{t} AND i.id > ?{id}))"
            );
        }
        // Fetch one extra row to learn whether another page follows.
        sql += &format!(" ORDER BY i.title COLLATE NOCASE, i.id LIMIT {}", limit + 1);

        let mut stmt = self.conn().prepare(&sql)?;
        let mut items = stmt
            .query_map(rusqlite::params_from_iter(args), summary_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let next = if items.len() > limit {
            items.truncate(limit);
            items.last().map(|last| ItemCursor {
                title: last.title.clone(),
                id: last.id,
            })
        } else {
            None
        };
        Ok(ItemPage { items, next })
    }

    /// An item with its blobs and their locations, or `None` if `uid` is unknown.
    pub fn item_get(&self, uid: &str) -> Result<Option<ItemDetail>> {
        let conn = self.conn();
        let found = conn
            .query_row(
                &format!("SELECT {SUMMARY_COLUMNS}, i.fields FROM items i WHERE i.uid = ?1"),
                [uid],
                |row| Ok((summary_from_row(row)?, row.get::<_, String>(6)?)),
            )
            .optional()?;
        let Some((item, fields)) = found else {
            return Ok(None);
        };
        let fields = serde_json::from_str(&fields).unwrap_or(serde_json::Value::Null);

        let mut blob_stmt = conn.prepare_cached(
            "SELECT hash, size, media_type, role, preferred, supersedes, first_seen
             FROM blobs WHERE item_id = ?1 ORDER BY preferred DESC, first_seen, hash",
        )?;
        let mut blobs = blob_stmt
            .query_map([item.id], |r| {
                Ok(BlobInfo {
                    hash: r.get(0)?,
                    size: r.get(1)?,
                    media_type: r.get(2)?,
                    role: r.get(3)?,
                    preferred: r.get(4)?,
                    supersedes: r.get(5)?,
                    first_seen: r.get(6)?,
                    locations: Vec::new(),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut loc_stmt = conn.prepare_cached(
            "SELECT path, size, mtime, state FROM locations WHERE hash = ?1 ORDER BY path",
        )?;
        for blob in &mut blobs {
            blob.locations = loc_stmt
                .query_map([blob.hash], |r| {
                    Ok(LocationInfo {
                        path: r.get(0)?,
                        size: r.get(1)?,
                        mtime: r.get(2)?,
                        state: r.get(3)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
        }
        Ok(Some(ItemDetail {
            item,
            fields,
            blobs,
        }))
    }

    /// Blobs present at more than one path, largest first.
    pub fn duplicates(&self) -> Result<Vec<DuplicateGroup>> {
        let mut stmt = self.conn().prepare(
            "SELECT l.hash, b.size, b.media_type, i.uid, i.title, l.path
             FROM locations l
             JOIN blobs b ON b.hash = l.hash
             LEFT JOIN items i ON i.id = b.item_id
             WHERE l.state = 'present' AND l.hash IN (
               SELECT hash FROM locations
               WHERE state = 'present' AND hash IS NOT NULL
               GROUP BY hash HAVING count(*) > 1)
             ORDER BY b.size DESC, l.hash, l.path",
        )?;
        let mut rows = stmt.query([])?;
        let mut groups: Vec<DuplicateGroup> = Vec::new();
        while let Some(r) = rows.next()? {
            let hash: ContentHash = r.get(0)?;
            let path: String = r.get(5)?;
            match groups.last_mut() {
                Some(group) if group.hash == hash => group.paths.push(path),
                _ => groups.push(DuplicateGroup {
                    hash,
                    size: r.get(1)?,
                    media_type: r.get(2)?,
                    item_uid: r.get(3)?,
                    item_title: r.get(4)?,
                    paths: vec![path],
                }),
            }
        }
        Ok(groups)
    }

    /// Catalog-wide counts.
    pub fn stats(&self) -> Result<Stats> {
        let conn = self.conn();
        let count = |sql: &str| -> Result<u64> {
            let n: i64 = conn.query_row(sql, [], |r| r.get(0))?;
            Ok(u64::try_from(n).unwrap_or(0))
        };
        Ok(Stats {
            items: count("SELECT count(*) FROM items")?,
            items_inbox: count("SELECT count(*) FROM items WHERE status = 'inbox'")?,
            blobs: count("SELECT count(*) FROM blobs")?,
            locations_present: count("SELECT count(*) FROM locations WHERE state = 'present'")?,
            locations_pending: count("SELECT count(*) FROM locations WHERE state = 'pending'")?,
            locations_missing: count("SELECT count(*) FROM locations WHERE state = 'missing'")?,
            total_bytes: count(
                "SELECT COALESCE(sum(size), 0) FROM locations WHERE state = 'present'",
            )?,
            unique_bytes: count(
                "SELECT COALESCE(sum(size), 0) FROM blobs WHERE hash IN
                   (SELECT hash FROM locations WHERE state = 'present')",
            )?,
            duplicate_groups: count(
                "SELECT count(*) FROM (SELECT hash FROM locations
                   WHERE state = 'present' AND hash IS NOT NULL
                   GROUP BY hash HAVING count(*) > 1)",
            )?,
        })
    }

    /// Resolve a full hash or a unique hex prefix (with or without `b3:`) to a known blob.
    pub fn resolve_hash(&self, prefix: &str) -> Result<ContentHash> {
        let (lo, hi) = ContentHash::prefix_range(prefix)
            .ok_or_else(|| Error::InvalidHash(prefix.to_owned()))?;
        let mut stmt = self
            .conn()
            .prepare_cached("SELECT hash FROM blobs WHERE hash BETWEEN ?1 AND ?2 LIMIT 2")?;
        let found = stmt
            .query_map(params![lo, hi], |r| r.get::<_, ContentHash>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        match found.as_slice() {
            [hash] => Ok(*hash),
            [] => Err(Error::HashNotFound(prefix.to_owned())),
            _ => Err(Error::AmbiguousHash(prefix.to_owned())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fts_query_quotes_words() {
        assert_eq!(
            fts_query("Spider-Man v2").unwrap(),
            "\"Spider\"* \"Man\"* \"v2\"*"
        );
        assert_eq!(fts_query("  \"*  "), None);
    }
}
