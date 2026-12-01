//! The catalog: `.archivist/catalog.sqlite3` (design §4). Owns the SQLite connection,
//! applies migrations and exposes the read-side query API ([`query`]).

pub mod query;
pub mod reading;
mod schema;

pub use query::{
    BlobInfo, CloudFileRow, ContentFilter, ContentState, DuplicateGroup, FacetCount,
    FacetValueCount, ItemCursor, ItemDetail, ItemFilter, ItemLink, ItemList, ItemPage, ItemSort,
    ItemSummary, LocationInfo, SignalInfo, SortKey, Stats, PAGE_ROLE,
};
pub use reading::{ReadingProgress, ReadingUpdate};
pub use schema::MIGRATIONS;

use crate::{Error, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::{path::Path, time::Duration};

/// File name of the catalog inside the library's meta directory.
pub const CATALOG_FILE: &str = "catalog.sqlite3";

/// `meta` key of the change counter (see [`Catalog::change_counter`]).
pub const META_CHANGE_COUNTER: &str = "change_counter";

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
        // WAL keeps readers (the UI) unblocked while a scan writes. It needs shared
        // memory, which network shares do not provide reliably: use the rollback
        // journal there.
        if is_network_path(path) {
            conn.pragma_update(None, "journal_mode", "DELETE")?;
            return Self::init(conn);
        }
        let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            // Some filesystems (network shares) refuse WAL; the default journal works too.
            conn.pragma_update(None, "journal_mode", "DELETE")?;
        }
        Self::init(conn)
    }

    /// The SQLite journal mode in use (`wal`, or `delete` on network shares).
    pub fn journal_mode(&self) -> Result<String> {
        Ok(self
            .conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))?)
    }

    /// Open an existing catalog read-only (no migrations), e.g. for a UI's query
    /// connection next to the [`crate::Library`]'s writer. Fails unless the catalog is
    /// at this build's schema version.
    pub fn open_readonly(path: &Path) -> Result<Catalog> {
        use rusqlite::OpenFlags;
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_URI,
        )?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        crate::format::register_sql(&conn)?;
        let catalog = Catalog { conn };
        let version = catalog.schema_version()?;
        if version != MIGRATIONS.len() {
            return Err(Error::UnsupportedCatalog {
                found: version,
                supported: MIGRATIONS.len(),
            });
        }
        Ok(catalog)
    }

    /// An in-memory catalog with the full schema, for tests and tools.
    pub fn open_in_memory() -> Result<Catalog> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Catalog> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        crate::format::register_sql(&conn)?;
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
        if current < latest && current > 0 {
            // A migrated catalog differs from the snapshot taken before migrating.
            self.bump_change_counter()?;
        }
        Ok(())
    }

    /// The catalog's change counter (`meta.change_counter`), bumped once per session
    /// that changed something; snapshots are skipped while it stays the same (D3).
    pub fn change_counter(&self) -> Result<u64> {
        Ok(self
            .meta_get(META_CHANGE_COUNTER)?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0))
    }

    /// Increment [`Catalog::change_counter`].
    pub(crate) fn bump_change_counter(&self) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta(key, value) VALUES (?1, '1')
             ON CONFLICT(key) DO UPDATE SET value = CAST(CAST(value AS INTEGER) + 1 AS TEXT)",
            [META_CHANGE_COUNTER],
        )?;
        Ok(())
    }

    /// Rows changed through this connection since it was opened (including
    /// rolled-back ones).
    pub(crate) fn total_changes(&self) -> u64 {
        self.conn.total_changes()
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
        // Nothing to do (the common case on every open): do not write at all.
        let current: Vec<(String, Option<String>, bool)> = self
            .conn
            .prepare("SELECT id, parent_type, hierarchical FROM node_types WHERE hierarchical")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let wanted: Vec<(String, Option<String>, bool)> = levels
            .iter()
            .enumerate()
            .map(|(i, level)| {
                (
                    level.clone(),
                    i.checked_sub(1).map(|p| levels[p].clone()),
                    true,
                )
            })
            .collect();
        let mut sorted = current.clone();
        sorted.sort();
        let mut wanted_sorted = wanted;
        wanted_sorted.sort();
        if sorted == wanted_sorted {
            return Ok(());
        }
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

/// Whether `path` is on a network share as far as the path shows: Windows UNC paths
/// (`\\server\share\…`, `\\?\UNC\…`). Mapped drive letters and macOS network mounts
/// are not detected yet.
pub fn is_network_path(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('/', "\\");
    let upper = text.to_ascii_uppercase();
    upper.starts_with(r"\\?\UNC\")
        || (text.starts_with(r"\\") && !text.starts_with(r"\\?\") && !text.starts_with(r"\\.\"))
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

/// Rebuild the derived text of the given items: their full-text rows (title, squashed
/// title words, paths of present and pending locations (placeholders included), the
/// names and aliases of applied tags, names and
/// aliases of the assigned hierarchy path) and the natural sort key `items.sort_title`.
/// Called after every change to an item's title, files, tags or placement, and for the
/// items under a node whose name, aliases or position changed.
pub(crate) fn refresh_fts(
    conn: &Connection,
    item_ids: impl IntoIterator<Item = i64>,
) -> Result<()> {
    let mut title = conn.prepare_cached("SELECT title, leaf_node FROM items WHERE id = ?1")?;
    let mut sort = conn.prepare_cached("UPDATE items SET sort_title = ?2 WHERE id = ?1")?;
    let mut delete = conn.prepare_cached("DELETE FROM items_fts WHERE rowid = ?1")?;
    let mut names = conn.prepare_cached(
        "WITH RECURSIVE up(id, depth) AS (
           SELECT ?1, 0 UNION ALL
           SELECT n.parent_id, up.depth + 1 FROM nodes n JOIN up ON n.id = up.id
           WHERE n.parent_id IS NOT NULL AND up.depth < 64)
         SELECT n.name FROM up JOIN nodes n ON n.id = up.id
         UNION ALL
         SELECT a.alias FROM up JOIN node_aliases a ON a.node_id = up.id",
    )?;
    let mut insert = conn.prepare_cached(
        "INSERT INTO items_fts(rowid, title, title_alt, path_text, tags_text, nodes_text)
         SELECT i.id, i.title, ?2,
                trim(COALESCE((SELECT group_concat(l.path, ' ')
                          FROM blobs b JOIN locations l ON l.hash = b.hash
                          WHERE b.item_id = i.id AND l.state != 'missing'), '') || ' ' ||
                     COALESCE((SELECT group_concat(l.path, ' ') FROM locations l
                          WHERE l.item_id = i.id AND l.state != 'missing'), '')),
                COALESCE((SELECT group_concat(x, ' ') FROM (
                            SELECT n.name AS x FROM item_tags t JOIN nodes n ON n.id = t.node_id
                            WHERE t.item_id = i.id AND t.state = 'applied'
                            UNION SELECT a.alias FROM item_tags t
                            JOIN node_aliases a ON a.node_id = t.node_id
                            WHERE t.item_id = i.id AND t.state = 'applied')), ''),
                ?3
         FROM items i WHERE i.id = ?1",
    )?;
    for id in item_ids {
        delete.execute([id])?;
        let Some((text, leaf)) = title
            .query_row([id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?))
            })
            .optional()?
        else {
            continue;
        };
        let nodes = match leaf {
            Some(leaf) => names
                .query_map([leaf], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .join(" "),
            None => String::new(),
        };
        sort.execute(params![id, natural_sort_key(&text)])?;
        insert.execute(params![id, squashed_words(&text), nodes])?;
    }
    Ok(())
}

/// Rebuild the search rows of every item placed under `node` or its descendants, or
/// tagged with one of them.
pub(crate) fn refresh_fts_under(conn: &Connection, node: i64) -> Result<()> {
    let ids: Vec<i64> = conn
        .prepare_cached(
            "WITH RECURSIVE sub(id, depth) AS (
               SELECT ?1, 0 UNION ALL
               SELECT n.id, sub.depth + 1 FROM nodes n JOIN sub ON n.parent_id = sub.id
               WHERE sub.depth < 64)
             SELECT i.id FROM items i WHERE i.leaf_node IN (SELECT id FROM sub)
             UNION SELECT t.item_id FROM item_tags t WHERE t.node_id IN (SELECT id FROM sub)",
        )?
        .query_map([node], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    refresh_fts(conn, ids)
}

/// Digits per number in [`natural_sort_key`]; longer numbers keep all their digits.
const SORT_DIGITS: usize = 10;

/// Sort key for natural title order: case and accents folded, numbers zero-padded so
/// "v2" sorts before "v10", runs of spaces and punctuation collapsed to one space.
pub fn natural_sort_key(title: &str) -> String {
    use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
    let folded: String = title
        .nfkd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect();
    let mut key = String::with_capacity(folded.len() + 8);
    let mut chars = folded.chars().peekable();
    let mut pending_space = false;
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            let mut digits = String::from(c);
            while let Some(d) = chars.peek().copied().filter(char::is_ascii_digit) {
                digits.push(d);
                chars.next();
            }
            let trimmed = digits.trim_start_matches('0');
            let trimmed = if trimmed.is_empty() { "0" } else { trimmed };
            if pending_space && !key.is_empty() {
                key.push(' ');
            }
            pending_space = false;
            for _ in trimmed.len()..SORT_DIGITS {
                key.push('0');
            }
            key.push_str(trimmed);
        } else if c.is_alphanumeric() {
            if pending_space && !key.is_empty() {
                key.push(' ');
            }
            pending_space = false;
            key.push(c);
        } else {
            pending_space = true;
        }
    }
    key
}

/// Words of `title` that contain punctuation, with only their letters and digits
/// ("X-Men: Blue" → "xmen"), so a search for "xmen" finds "X-Men".
pub(crate) fn squashed_words(title: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for word in title.split_whitespace() {
        let squashed: String = word
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        let pieces = word
            .split(|c: char| !c.is_alphanumeric())
            .filter(|p| !p.is_empty())
            .count();
        if pieces > 1 && !out.contains(&squashed) {
            out.push(squashed);
        }
    }
    out.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_sort_keys() {
        let mut titles = vec![
            "Saga v10",
            "saga v2",
            "Saga v1",
            "Ságb",
            "Saga  v02.5",
            "10 Bullets",
            "9 lives",
        ];
        titles.sort_by_key(|t| natural_sort_key(t));
        assert_eq!(
            titles,
            [
                "9 lives",
                "10 Bullets",
                "Saga v1",
                "saga v2",
                "Saga  v02.5",
                "Saga v10",
                "Ságb"
            ]
        );
        assert_eq!(natural_sort_key("X-Men: Blue"), "x men blue");
        assert_eq!(natural_sort_key("v007"), "v0000000007");
    }

    #[test]
    fn squashed_words_join_punctuated_words() {
        assert_eq!(squashed_words("X-Men: Blue"), "xmen");
        assert_eq!(squashed_words("Spider-Man / Deadpool D&D"), "spiderman dd");
        assert_eq!(squashed_words("Plain title"), "");
    }

    #[test]
    fn fresh_catalog_is_at_latest_version() {
        let catalog = Catalog::open_in_memory().unwrap();
        assert_eq!(catalog.schema_version().unwrap(), MIGRATIONS.len());
    }

    #[test]
    fn fresh_catalog_has_the_full_schema() {
        let catalog = Catalog::open_in_memory().unwrap();
        let names = |kind: &str| -> Vec<String> {
            catalog
                .conn()
                .prepare(
                    "SELECT name FROM sqlite_schema WHERE type = ?1 AND name NOT LIKE 'sqlite_%'
                       AND name NOT LIKE 'items_fts_%' ORDER BY name",
                )
                .unwrap()
                .query_map([kind], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        };
        assert_eq!(
            names("table"),
            [
                "assistant_done",
                "attachments",
                "blobs",
                "extract_state",
                "item_redirects",
                "item_tags",
                "items",
                "items_fts",
                "locations",
                "meta",
                "node_aliases",
                "node_rejections",
                "node_types",
                "nodes",
                "placeholder_signals",
                "provider_cache",
                "reading_prefs",
                "reading_progress",
                "signals",
                "suggestions",
                "tag_rules",
            ]
        );
        assert_eq!(
            names("index"),
            [
                "attachments_item",
                "blobs_item",
                "blobs_one_preferred",
                "blobs_supersedes",
                "item_redirects_new",
                "item_tags_node",
                "item_tags_source",
                "items_leaf_node",
                "items_part_of",
                "items_sort_title",
                "items_status_title",
                "items_title",
                "locations_hash",
                "locations_item",
                "locations_state",
                "node_aliases_node",
                "node_types_parent",
                "nodes_parent",
                "nodes_top_unique",
                "placeholder_signals_item",
                "signals_hash",
                "signals_hash_source",
                "suggestions_confidence",
                "suggestions_leaf",
                "tag_rules_node",
            ]
        );
        let columns = |table: &str| -> Vec<String> {
            catalog
                .conn()
                .prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        };
        assert_eq!(
            columns("node_rejections"),
            ["type_id", "parent_id", "alias"]
        );
        assert!(columns("provider_cache").contains(&"config".to_owned()));
        assert!(columns("items").contains(&"sort_title".to_owned()));
        assert!(columns("items").contains(&"part_of".to_owned()));
        assert!(columns("locations").contains(&"disk_path".to_owned()));
        assert!(columns("locations").contains(&"item_id".to_owned()));
        assert_eq!(
            columns("items_fts"),
            ["title", "title_alt", "path_text", "tags_text", "nodes_text"]
        );
    }

    #[test]
    fn a_v3_catalog_migrates_to_tags_with_provenance() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CATALOG_FILE);
        {
            let conn = Connection::open(&path).unwrap();
            for sql in &MIGRATIONS[..3] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", 3).unwrap();
            conn.execute_batch(
                "INSERT INTO node_types(id, label, hierarchical) VALUES ('genre', 'Genre', 0);
                 INSERT INTO nodes(type_id, name, sort_name) VALUES ('genre', 'Horror', 'horror');
                 INSERT INTO items(uid, title) VALUES ('i1', 'Hellblazer');
                 INSERT INTO item_tags(item_id, node_id) VALUES (1, 1);",
            )
            .unwrap();
        }
        let catalog = Catalog::open(&path).unwrap();
        assert_eq!(catalog.schema_version().unwrap(), MIGRATIONS.len());
        let row: (String, String, i64) = catalog
            .conn()
            .query_row("SELECT source, state, added FROM item_tags", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!(row, ("user".into(), "applied".into(), 0));
        let (facet, position): (i64, i64) = catalog
            .conn()
            .query_row(
                "SELECT facet, position FROM node_types WHERE id = 'genre'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((facet, position), (0, 0));
        // The preset's groups are added once; a group that exists keeps its tags.
        crate::tags::seed_facets(
            catalog.conn(),
            &[crate::preset::FacetDef {
                id: "genre".into(),
                label: "Genre".into(),
            }],
        )
        .unwrap();
        assert_eq!(
            catalog.item_tags("i1").unwrap()[0].name,
            "Horror",
            "an active tag group now"
        );
    }

    #[test]
    fn a_v4_catalog_migrates_to_reading_progress() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CATALOG_FILE);
        {
            let conn = Connection::open(&path).unwrap();
            for sql in &MIGRATIONS[..4] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", 4).unwrap();
            conn.execute_batch(
                "INSERT INTO items(uid, title, reading) VALUES ('i1', 'Saga', 'read');",
            )
            .unwrap();
        }
        let catalog = Catalog::open(&path).unwrap();
        assert_eq!(catalog.schema_version().unwrap(), MIGRATIONS.len());
        // Existing reading status stays; no progress until the reader saves some.
        assert_eq!(catalog.reading_status("i1").unwrap(), "read");
        assert_eq!(catalog.reading_progress("i1").unwrap(), None);
        let saved = catalog
            .reading_progress_save(
                "i1",
                &ReadingUpdate {
                    position: "3".into(),
                    page: Some(3),
                    pages: Some(10),
                    fraction: 0.3,
                    finished: false,
                },
            )
            .unwrap();
        assert_eq!(saved, "read", "never downgraded");
        // The progress row goes with its item.
        catalog
            .conn()
            .execute("DELETE FROM items WHERE uid = 'i1'", [])
            .unwrap();
        let rows: i64 = catalog
            .conn()
            .query_row("SELECT count(*) FROM reading_progress", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0);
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
    fn network_paths() {
        assert!(is_network_path(Path::new(
            r"\\nas\books\.archivist\catalog.sqlite3"
        )));
        assert!(is_network_path(Path::new(r"\\?\UNC\nas\books\x")));
        assert!(!is_network_path(Path::new(r"\\?\C:\books\x")));
        assert!(!is_network_path(Path::new("C:/books/x")));
        assert!(!is_network_path(Path::new("/Users/me/books")));
    }

    #[test]
    fn readonly_catalog_reads_but_never_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CATALOG_FILE);
        Catalog::open(&path).unwrap().meta_set("k", "v").unwrap();
        let reader = Catalog::open_readonly(&path).unwrap();
        assert_eq!(reader.meta_get("k").unwrap().as_deref(), Some("v"));
        assert!(reader.meta_set("k", "w").is_err());
        assert!(Catalog::open_readonly(&dir.path().join("missing.sqlite3")).is_err());
    }

    #[test]
    fn top_level_node_names_are_unique() {
        let catalog = Catalog::open_in_memory().unwrap();
        let conn = catalog.conn();
        conn.execute(
            "INSERT INTO node_types(id, label, hierarchical) VALUES ('publisher', 'P', 1)",
            [],
        )
        .unwrap();
        let insert = "INSERT INTO nodes(type_id, parent_id, name, sort_name)
                      VALUES ('publisher', NULL, 'Marvel', 'marvel')";
        conn.execute(insert, []).unwrap();
        assert!(conn.execute(insert, []).is_err());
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
