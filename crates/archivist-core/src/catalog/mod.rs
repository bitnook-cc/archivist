//! The catalog: `.archivist/catalog.sqlite3` (design §4). Owns the SQLite connection,
//! applies migrations and exposes the read-side query API ([`query`]).

pub mod query;
mod schema;

pub use query::{
    BlobInfo, DuplicateGroup, ItemCursor, ItemDetail, ItemFilter, ItemPage, ItemSummary,
    LocationInfo, Stats,
};
pub use schema::MIGRATIONS;

use crate::{Error, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::{path::Path, time::Duration};

/// File name of the catalog inside the library's meta directory.
pub const CATALOG_FILE: &str = "catalog.sqlite3";

/// How long a statement waits for a lock held by another connection before failing.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// An open catalog database.
#[derive(Debug)]
pub struct Catalog {
    conn: Connection,
}

impl Catalog {
    /// Open (creating if needed) the catalog at `path` and bring its schema up to date.
    pub fn open(path: &Path) -> Result<Catalog> {
        let conn = Connection::open(path)?;
        // WAL keeps readers (the UI) unblocked while a scan writes.
        let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            // Some filesystems (network shares) refuse WAL; the default journal works too.
            conn.pragma_update(None, "journal_mode", "DELETE")?;
        }
        Self::init(conn)
    }

    /// An in-memory catalog with the full schema, for tests and tools.
    pub fn open_in_memory() -> Result<Catalog> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Catalog> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let mut catalog = Catalog { conn };
        catalog.migrate()?;
        Ok(catalog)
    }

    /// Apply all pending migrations, each in its own transaction.
    fn migrate(&mut self) -> Result<()> {
        let current = self.schema_version()?;
        let latest = MIGRATIONS.len();
        if current > latest {
            return Err(Error::UnsupportedCatalog {
                found: current,
                supported: latest,
            });
        }
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(current) {
            let tx = self.conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", index + 1)?;
            tx.commit()?;
        }
        Ok(())
    }

    /// Number of migrations applied (`PRAGMA user_version`).
    pub fn schema_version(&self) -> Result<usize> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        Ok(usize::try_from(version).unwrap_or(0))
    }

    /// Make `node_types` reflect the schema levels: each level is hierarchical and
    /// parented to the previous one; types no longer in `levels` become free tags.
    /// User-edited labels are kept.
    pub fn sync_node_types(&mut self, levels: &[String]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("UPDATE node_types SET hierarchical = 0", [])?;
        let mut parent: Option<&str> = None;
        for level in levels {
            tx.execute(
                "INSERT INTO node_types(id, label, parent_type, hierarchical)
                 VALUES (?1, ?2, ?3, 1)
                 ON CONFLICT(id) DO UPDATE
                 SET parent_type = excluded.parent_type, hierarchical = 1",
                params![level, label_for(level), parent],
            )?;
            parent = Some(level);
        }
        tx.commit()?;
        Ok(())
    }

    /// Read a value from the `meta` table.
    pub fn meta_get(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    /// Write a value to the `meta` table.
    pub fn meta_set(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// The underlying connection, for read queries.
    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    /// The underlying connection, for transactions.
    pub(crate) fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

/// "publisher" → "Publisher", "series_index" → "Series index".
fn label_for(id: &str) -> String {
    let spaced = id.replace(['_', '-'], " ");
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Rebuild the full-text rows of the given items (title + paths of their present
/// and pending locations).
pub(crate) fn refresh_fts(
    conn: &Connection,
    item_ids: impl IntoIterator<Item = i64>,
) -> Result<()> {
    let mut delete = conn.prepare_cached("DELETE FROM items_fts WHERE rowid = ?1")?;
    let mut insert = conn.prepare_cached(
        "INSERT INTO items_fts(rowid, title, path_text, tags_text)
         SELECT i.id, i.title,
                COALESCE((SELECT group_concat(l.path, ' ')
                          FROM blobs b JOIN locations l ON l.hash = b.hash
                          WHERE b.item_id = i.id AND l.state != 'missing'), ''),
                ''
         FROM items i WHERE i.id = ?1",
    )?;
    for id in item_ids {
        delete.execute([id])?;
        insert.execute([id])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_catalog_is_at_latest_version() {
        let catalog = Catalog::open_in_memory().unwrap();
        assert_eq!(catalog.schema_version().unwrap(), MIGRATIONS.len());
    }

    #[test]
    fn reopen_does_not_reapply_migrations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CATALOG_FILE);
        Catalog::open(&path)
            .unwrap()
            .meta_set("probe", "1")
            .unwrap();
        let catalog = Catalog::open(&path).unwrap();
        assert_eq!(catalog.meta_get("probe").unwrap().as_deref(), Some("1"));
        assert_eq!(catalog.schema_version().unwrap(), MIGRATIONS.len());
    }

    #[test]
    fn newer_catalog_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CATALOG_FILE);
        drop(Catalog::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", 999).unwrap();
        drop(conn);
        assert!(matches!(
            Catalog::open(&path),
            Err(Error::UnsupportedCatalog { found: 999, .. })
        ));
    }

    #[test]
    fn node_types_follow_levels() {
        let mut catalog = Catalog::open_in_memory().unwrap();
        let levels = ["system", "edition", "category"].map(String::from);
        catalog.sync_node_types(&levels).unwrap();
        let rows: Vec<(String, String, Option<String>, i64)> = catalog
            .conn()
            .prepare("SELECT id, label, parent_type, hierarchical FROM node_types ORDER BY rowid")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            rows,
            [
                ("system".into(), "System".into(), None, 1),
                ("edition".into(), "Edition".into(), Some("system".into()), 1),
                (
                    "category".into(),
                    "Category".into(),
                    Some("edition".into()),
                    1
                ),
            ]
        );
        catalog.sync_node_types(&levels[..1]).unwrap();
        let hierarchical: i64 = catalog
            .conn()
            .query_row(
                "SELECT hierarchical FROM node_types WHERE id = 'category'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hierarchical, 0);
    }
}
