//! The tag ontology (design §4.2, §4.3, §6.2, §6.4): typed values with aliases.
//!
//! Every node is a value of its type, on its own: there is no tree. The values of the
//! library's folder levels (publisher, series, author, system…) are an item's *place*:
//! its level fields, stored like tags in `item_tags` (at most one value per level) and
//! set only by decisions (accepting a suggestion, the user, the assistant). A pending
//! suggestion names its values in `suggestion_nodes`. The tree the sidebar shows, and
//! the one analysis matches against, is derived from the values items share
//! ([`Catalog::ontology_tree`], `analyze::vocab`).
//!
//! Nodes are `proposed` (created by analysis, shown with a `?` until reviewed) or
//! `confirmed` (created, edited or accepted by the user). Every change bumps the
//! `ontology_rev` counter in `meta`, so the UI can cheaply tell when to refetch.

pub mod normalize;

use crate::{catalog::Catalog, Error, Result};
use normalize::normalize_name;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

pub const PROPOSED: &str = "proposed";
pub const CONFIRMED: &str = "confirmed";

/// `meta` key of the ontology revision counter.
pub const META_ONTOLOGY_REV: &str = "ontology_rev";

/// A node with its aliases.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NodeInfo {
    pub id: i64,
    pub type_id: String,
    pub name: String,
    /// `proposed` | `confirmed`.
    pub status: String,
    /// Normalized aliases (including the normalized name).
    pub aliases: Vec<String>,
}

/// A node in [`Catalog::ontology_tree`]: a value under the values of the levels above
/// it that items share with it. One value can appear under several parents.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TreeNode {
    pub id: i64,
    pub type_id: String,
    pub name: String,
    /// `proposed` | `confirmed`.
    pub status: String,
    /// Items placed here or below.
    pub items: u64,
    /// Items with a pending suggestion here or below.
    pub suggested: u64,
    pub children: Vec<TreeNode>,
}

/// One step of an item's place, outermost level first.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PathNode {
    pub id: i64,
    pub type_id: String,
    pub name: String,
    pub status: String,
}

/// An item's fields with its place as fields too (`publisher`, `series`… → the value's
/// name), as everything outside the catalog sees them: the place wins.
pub fn fields_with_place(fields: &serde_json::Value, place: &[PathNode]) -> serde_json::Value {
    let mut out = match fields {
        serde_json::Value::Object(map) => map.clone(),
        _ => serde_json::Map::new(),
    };
    for node in place {
        out.insert(
            node.type_id.clone(),
            serde_json::Value::from(node.name.clone()),
        );
    }
    serde_json::Value::Object(out)
}

/// Increment `ontology_rev`.
pub(crate) fn bump_rev(conn: &Connection) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, '1')
         ON CONFLICT(key) DO UPDATE SET value = CAST(CAST(value AS INTEGER) + 1 AS TEXT)",
        [META_ONTOLOGY_REV],
    )?;
    Ok(())
}

/// The folder levels' node types, outermost first (`node_types.parent_type` chain of
/// the hierarchical types).
pub(crate) fn level_types(conn: &Connection) -> Result<Vec<String>> {
    let rows: Vec<(String, Option<String>)> = conn
        .prepare_cached("SELECT id, parent_type FROM node_types WHERE hierarchical")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let ids: HashSet<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    let mut order: Vec<String> = Vec::new();
    let mut next = rows
        .iter()
        .find(|(_, p)| p.as_deref().is_none_or(|p| !ids.contains(p)))
        .map(|r| r.0.clone());
    while let Some(t) = next {
        if order.contains(&t) || order.len() > 32 {
            break;
        }
        next = rows
            .iter()
            .find(|(_, p)| p.as_deref() == Some(t.as_str()))
            .map(|r| r.0.clone());
        order.push(t);
    }
    Ok(order)
}

/// Where an item's level values are read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathOf {
    /// The item's place (`item_tags`).
    Item,
    /// Its pending suggestion (`suggestion_nodes`).
    Suggestion,
}

/// Reads places, in level order. Make one per batch: it caches the levels.
pub(crate) struct Paths {
    levels: Vec<String>,
}

impl Paths {
    pub fn new(conn: &Connection) -> Result<Paths> {
        Ok(Paths {
            levels: level_types(conn)?,
        })
    }

    pub fn levels(&self) -> &[String] {
        &self.levels
    }

    /// The place of `item` (or of its suggestion): one value per level, in level order.
    pub fn get(&self, conn: &Connection, of: PathOf, item: i64) -> Result<Vec<PathNode>> {
        let sql = match of {
            PathOf::Item => {
                "SELECT n.id, n.type_id, n.name, n.status FROM item_tags t
                 JOIN nodes n ON n.id = t.node_id JOIN node_types ty ON ty.id = n.type_id
                 WHERE t.item_id = ?1 AND t.state = 'applied' AND ty.hierarchical
                 ORDER BY t.rowid"
            }
            PathOf::Suggestion => {
                "SELECT n.id, n.type_id, n.name, n.status FROM suggestion_nodes s
                 JOIN nodes n ON n.id = s.node_id JOIN node_types ty ON ty.id = n.type_id
                 WHERE s.item_id = ?1 AND ty.hierarchical"
            }
        };
        let rows: Vec<PathNode> = conn
            .prepare_cached(sql)?
            .query_map([item], |r| {
                Ok(PathNode {
                    id: r.get(0)?,
                    type_id: r.get(1)?,
                    name: r.get(2)?,
                    status: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(self.order(rows))
    }

    /// One node per level (the first given wins), in level order.
    pub fn order(&self, nodes: Vec<PathNode>) -> Vec<PathNode> {
        let mut by_level: Vec<Option<PathNode>> = vec![None; self.levels.len()];
        for node in nodes {
            if let Some(i) = self.levels.iter().position(|l| *l == node.type_id) {
                by_level[i].get_or_insert(node);
            }
        }
        by_level.into_iter().flatten().collect()
    }
}

/// The place of `item` (see [`Paths::get`]).
pub(crate) fn item_path(conn: &Connection, item: i64) -> Result<Vec<PathNode>> {
    Paths::new(conn)?.get(conn, PathOf::Item, item)
}

/// The place `item`'s pending suggestion names.
pub(crate) fn suggestion_path(conn: &Connection, item: i64) -> Result<Vec<PathNode>> {
    Paths::new(conn)?.get(conn, PathOf::Suggestion, item)
}

/// Clear `item`'s place (its level values).
pub(crate) fn clear_item_path(conn: &Connection, item: i64) -> Result<()> {
    conn.prepare_cached(
        "DELETE FROM item_tags WHERE item_id = ?1 AND node_id IN
           (SELECT n.id FROM nodes n JOIN node_types ty ON ty.id = n.type_id
            WHERE ty.hierarchical)",
    )?
    .execute([item])?;
    Ok(())
}

/// Set `item`'s values at the levels of `nodes` (each replaces the item's value of its
/// level; other levels keep theirs), with `source` (`user`, `provider:assistant`).
pub(crate) fn set_item_levels(
    conn: &Connection,
    item: i64,
    nodes: &[i64],
    source: &str,
) -> Result<()> {
    let now = crate::journal::unix_now();
    for &node in nodes {
        conn.prepare_cached(
            "DELETE FROM item_tags WHERE item_id = ?1 AND node_id != ?2 AND node_id IN
               (SELECT id FROM nodes WHERE type_id = (SELECT type_id FROM nodes WHERE id = ?2))",
        )?
        .execute(params![item, node])?;
        conn.prepare_cached(
            "INSERT INTO item_tags(item_id, node_id, source, state, added)
             VALUES (?1, ?2, ?3, 'applied', ?4)
             ON CONFLICT(item_id, node_id) DO UPDATE SET source = excluded.source,
               state = 'applied'",
        )?
        .execute(params![item, node, source, now])?;
    }
    Ok(())
}

/// Replace `item`'s place with `nodes`.
pub(crate) fn set_item_path(
    conn: &Connection,
    item: i64,
    nodes: &[i64],
    source: &str,
) -> Result<()> {
    clear_item_path(conn, item)?;
    set_item_levels(conn, item, nodes, source)
}

/// Replace the values `item`'s suggestion names (the suggestion row must exist).
pub(crate) fn set_suggestion_path(conn: &Connection, item: i64, nodes: &[i64]) -> Result<()> {
    conn.prepare_cached("DELETE FROM suggestion_nodes WHERE item_id = ?1")?
        .execute([item])?;
    let mut insert = conn.prepare_cached(
        "INSERT OR IGNORE INTO suggestion_nodes(item_id, node_id) VALUES (?1, ?2)",
    )?;
    for node in nodes {
        insert.execute(params![item, node])?;
    }
    Ok(())
}

fn node_row(conn: &Connection, id: i64) -> Result<(String, String, String)> {
    conn.prepare_cached("SELECT type_id, name, status FROM nodes WHERE id = ?1")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?
        .ok_or(Error::NodeNotFound(id))
}

/// Whether `type_id` is one of the folder levels.
fn is_level(conn: &Connection, type_id: &str) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT hierarchical FROM node_types WHERE id = ?1")?
        .query_row([type_id], |r| r.get::<_, bool>(0))
        .optional()?
        .unwrap_or(false))
}

/// A value of `type_id` whose aliases include the normalized `name` (confirmed first).
pub(crate) fn find_value(conn: &Connection, type_id: &str, name: &str) -> Result<Option<i64>> {
    let alias = normalize_name(name);
    Ok(conn
        .prepare_cached(
            "SELECT n.id FROM nodes n JOIN node_aliases a ON a.node_id = n.id
             WHERE n.type_id = ?1 AND a.alias = ?2
             ORDER BY n.status = 'confirmed' DESC, n.id LIMIT 1",
        )?
        .query_row(params![type_id, alias], |r| r.get(0))
        .optional()?)
}

/// Insert a value and its normalized name as an alias. A name that already exists for
/// the type is an [`Error::Conflict`], not a raw SQLite error.
pub(crate) fn insert_node(
    conn: &Connection,
    type_id: &str,
    name: &str,
    status: &str,
) -> Result<i64> {
    let inserted = conn
        .prepare_cached(
            "INSERT INTO nodes(type_id, parent_id, name, sort_name, status) VALUES (?1, NULL, ?2, ?3, ?4)",
        )?
        .execute(params![type_id, name, normalize_name(name), status]);
    match inserted {
        Ok(_) => {}
        Err(rusqlite::Error::SqliteFailure(e, _))
            if e.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            return Err(Error::Conflict(format!(
                "a {type_id} named '{name}' already exists"
            )));
        }
        Err(e) => return Err(e.into()),
    }
    let id = conn.last_insert_rowid();
    add_alias(conn, id, name)?;
    Ok(id)
}

/// The value of `type_id` named `name` (by alias), or a new one with `status`.
pub(crate) fn value_of(conn: &Connection, type_id: &str, name: &str, status: &str) -> Result<i64> {
    match find_value(conn, type_id, name)? {
        Some(id) => Ok(id),
        None => insert_node(conn, type_id, name, status),
    }
}

/// Forget a rejected name of `type_id` (under any parent): an explicit user action on
/// that name overrides the rejection.
pub(crate) fn clear_rejection(conn: &Connection, type_id: &str, name: &str) -> Result<()> {
    conn.prepare_cached("DELETE FROM node_rejections WHERE type_id = ?1 AND alias = ?2")?
        .execute(params![type_id, normalize_name(name)])?;
    Ok(())
}

/// Renew the aliases stored from node names by an older [`normalize_name`]
/// (review C33: `й` and `и` were one letter). For each node whose name normalizes
/// differently now, the old form is replaced by the new one. Aliases learned from
/// other spellings keep their stored form (their text is not kept). Runs once per
/// [`normalize::NORMALIZE_VERSION`].
pub(crate) fn renormalize_aliases(conn: &Connection) -> Result<()> {
    const KEY: &str = "normalize_version";
    let version: i64 = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [KEY], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    if version >= normalize::NORMALIZE_VERSION {
        return Ok(());
    }
    let nodes: Vec<(i64, String)> = conn
        .prepare("SELECT id, name FROM nodes")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, name) in nodes {
        let (old, new) = (normalize::normalize_name_v1(&name), normalize_name(&name));
        if old == new {
            continue;
        }
        conn.execute(
            "DELETE FROM node_aliases WHERE node_id = ?1 AND alias = ?2",
            params![id, old],
        )?;
        add_alias(conn, id, &name)?;
        conn.execute(
            "UPDATE nodes SET sort_name = ?2 WHERE id = ?1",
            params![id, new],
        )?;
    }
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![KEY, normalize::NORMALIZE_VERSION.to_string()],
    )?;
    Ok(())
}

/// Add a (normalized) alias to a node; empty aliases are ignored.
pub(crate) fn add_alias(conn: &Connection, node: i64, alias: &str) -> Result<()> {
    let alias = normalize_name(alias);
    if !alias.is_empty() {
        conn.prepare_cached("INSERT OR IGNORE INTO node_aliases(node_id, alias) VALUES (?1, ?2)")?
            .execute(params![node, alias])?;
    }
    Ok(())
}

/// Confirm `nodes`. Whether any changed.
pub(crate) fn confirm_nodes(conn: &Connection, nodes: &[i64]) -> Result<bool> {
    let mut changed = 0;
    let mut stmt = conn.prepare_cached(
        "UPDATE nodes SET status = 'confirmed' WHERE id = ?1 AND status != 'confirmed'",
    )?;
    for node in nodes {
        changed += stmt.execute([node])?;
    }
    Ok(changed > 0)
}

/// Merge `source` into `into` (same type): items, suggestions, tags, folder rules and
/// rejections under it are re-pointed, and the source's name and aliases become
/// aliases of `into`.
fn merge_one(conn: &Connection, source: i64, into: i64) -> Result<()> {
    if source == into {
        return Ok(());
    }
    // Tags (and places) move over; where the item has both, applied wins over removed.
    conn.prepare_cached(
        "INSERT INTO item_tags(item_id, node_id, source, state, added)
         SELECT item_id, ?2, source, state, added FROM item_tags WHERE node_id = ?1
         ON CONFLICT(item_id, node_id) DO UPDATE SET
           state = CASE WHEN item_tags.state = 'applied' OR excluded.state = 'applied'
                        THEN 'applied' ELSE 'removed' END,
           source = CASE WHEN item_tags.state = 'applied' THEN item_tags.source
                         ELSE excluded.source END",
    )?
    .execute(params![source, into])?;
    conn.prepare_cached("DELETE FROM item_tags WHERE node_id = ?1")?
        .execute([source])?;
    conn.prepare_cached(
        "INSERT OR IGNORE INTO suggestion_nodes(item_id, node_id)
         SELECT item_id, ?2 FROM suggestion_nodes WHERE node_id = ?1",
    )?
    .execute(params![source, into])?;
    conn.prepare_cached("DELETE FROM suggestion_nodes WHERE node_id = ?1")?
        .execute([source])?;
    conn.prepare_cached("UPDATE OR IGNORE tag_rules SET node_id = ?2 WHERE node_id = ?1")?
        .execute(params![source, into])?;
    conn.prepare_cached(
        "UPDATE OR IGNORE node_rejections SET parent_id = ?2 WHERE parent_id = ?1",
    )?
    .execute(params![source, into])?;
    conn.prepare_cached(
        "INSERT OR IGNORE INTO node_aliases(node_id, alias)
         SELECT ?2, alias FROM node_aliases WHERE node_id = ?1",
    )?
    .execute(params![source, into])?;
    conn.prepare_cached("DELETE FROM nodes WHERE id = ?1")?
        .execute([source])?;
    Ok(())
}

/// Items whose place (any status) or applied tags include `node`.
fn items_with(conn: &Connection, node: i64) -> Result<Vec<i64>> {
    Ok(conn
        .prepare_cached("SELECT item_id FROM item_tags WHERE node_id = ?1 AND state = 'applied'")?
        .query_map([node], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

impl Catalog {
    /// The values a path of names or aliases names, one per name, at the folder levels
    /// from the top down (`["D&D", "5e"]`; optional levels may be skipped).
    pub fn node_resolve_path(&self, names: &[&str]) -> Result<Option<Vec<i64>>> {
        let conn = self.conn();
        let levels = level_types(conn)?;
        let mut path = Vec::new();
        let mut from = 0;
        for name in names {
            let found = levels
                .iter()
                .enumerate()
                .skip(from)
                .find_map(|(i, level)| match find_value(conn, level, name) {
                    Ok(Some(id)) => Some(Ok((i, id))),
                    Ok(None) => None,
                    Err(e) => Some(Err(e)),
                })
                .transpose()?;
            let Some((i, id)) = found else {
                return Ok(None);
            };
            path.push(id);
            from = i + 1;
        }
        Ok(Some(path))
    }

    /// Revision counter of the ontology, bumped on every change.
    pub fn ontology_rev(&self) -> Result<u64> {
        Ok(self
            .meta_get(META_ONTOLOGY_REV)?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0))
    }

    /// A node with its aliases.
    pub fn node_get(&self, id: i64) -> Result<Option<NodeInfo>> {
        let conn = self.conn();
        let Ok((type_id, name, status)) = node_row(conn, id) else {
            return Ok(None);
        };
        let aliases = conn
            .prepare_cached("SELECT alias FROM node_aliases WHERE node_id = ?1 ORDER BY alias")?
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(NodeInfo {
            id,
            type_id,
            name,
            status,
            aliases,
        }))
    }

    /// An item's place: its level values, outermost first (empty when unplaced).
    pub fn item_path(&self, item: i64) -> Result<Vec<PathNode>> {
        item_path(self.conn(), item)
    }

    /// Find a value of `type_id` by name or alias (normalized).
    pub fn node_find(&self, type_id: &str, name: &str) -> Result<Option<i64>> {
        find_value(self.conn(), type_id, name)
    }

    /// Create a value. Fails if the type already has one with that name or alias.
    pub fn node_create(&mut self, type_id: &str, name: &str, status: &str) -> Result<i64> {
        let name = name.trim();
        if normalize_name(name).is_empty() {
            return Err(Error::InvalidOntology("node names cannot be empty".into()));
        }
        if status != PROPOSED && status != CONFIRMED {
            return Err(Error::InvalidOntology(format!("unknown status '{status}'")));
        }
        let tx = self.conn_mut().transaction()?;
        let known: bool = tx
            .query_row("SELECT 1 FROM node_types WHERE id = ?1", [type_id], |_| {
                Ok(())
            })
            .optional()?
            .is_some();
        if !known {
            return Err(Error::InvalidOntology(format!(
                "unknown node type '{type_id}'"
            )));
        }
        if find_value(&tx, type_id, name)?.is_some() {
            return Err(Error::Conflict(format!(
                "a {type_id} named '{name}' already exists"
            )));
        }
        let id = insert_node(&tx, type_id, name, status)?;
        clear_rejection(&tx, type_id, name)?;
        bump_rev(&tx)?;
        tx.commit()?;
        Ok(id)
    }

    /// Rename a value. The old name stays an alias, so values that matched it still do.
    /// Renaming confirms the node.
    pub fn node_rename(&mut self, id: i64, name: &str) -> Result<()> {
        let name = name.trim();
        if normalize_name(name).is_empty() {
            return Err(Error::InvalidOntology("node names cannot be empty".into()));
        }
        let tx = self.conn_mut().transaction()?;
        let (type_id, ..) = node_row(&tx, id)?;
        if let Some(other) = find_value(&tx, &type_id, name)? {
            if other != id {
                return Err(Error::Conflict(format!(
                    "a {type_id} named '{name}' already exists; merge instead"
                )));
            }
        }
        tx.execute(
            "UPDATE nodes SET name = ?2, sort_name = ?3, status = 'confirmed' WHERE id = ?1",
            params![id, name, normalize_name(name)],
        )?;
        add_alias(&tx, id, name)?;
        clear_rejection(&tx, &type_id, name)?;
        crate::catalog::refresh_fts_under(&tx, id)?;
        bump_rev(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Add an alias to a node (stored normalized).
    pub fn alias_add(&mut self, id: i64, alias: &str) -> Result<()> {
        let tx = self.conn_mut().transaction()?;
        node_row(&tx, id)?;
        add_alias(&tx, id, alias)?;
        crate::catalog::refresh_fts_under(&tx, id)?;
        bump_rev(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Merge `sources` into `into`. All must have the same type. Source names become
    /// aliases; items, suggestions and tags are re-pointed. Confirms `into`.
    pub fn node_merge(&mut self, sources: &[i64], into: i64) -> Result<()> {
        let tx = self.conn_mut().transaction()?;
        let (into_type, ..) = node_row(&tx, into)?;
        let mut touched = items_with(&tx, into)?;
        for &source in sources {
            if source == into {
                continue;
            }
            let (source_type, ..) = node_row(&tx, source)?;
            if source_type != into_type {
                return Err(Error::InvalidOntology(format!(
                    "cannot merge a {source_type} into a {into_type}"
                )));
            }
            touched.extend(items_with(&tx, source)?);
            merge_one(&tx, source, into)?;
        }
        confirm_nodes(&tx, &[into])?;
        crate::catalog::refresh_fts(&tx, touched)?;
        bump_rev(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Confirm a node.
    pub fn node_confirm(&mut self, id: i64) -> Result<()> {
        let tx = self.conn_mut().transaction()?;
        node_row(&tx, id)?;
        confirm_nodes(&tx, &[id])?;
        bump_rev(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Reject a value: it is deleted, items placed with it (accepted, not filed) or
    /// suggested with it fall back to unassigned (`inbox`), and its name is remembered
    /// so analysis does not propose it again (creating or assigning the name explicitly
    /// clears the rejection). Fails if filed items are placed with it. Returns the
    /// number of items affected.
    pub fn node_reject(&mut self, id: i64) -> Result<usize> {
        let tx = self.conn_mut().transaction()?;
        let (type_id, name, _) = node_row(&tx, id)?;
        let tagged = items_with(&tx, id)?;
        let mut affected = 0;
        if is_level(&tx, &type_id)? {
            let filed: i64 = tx.query_row(
                "SELECT count(*) FROM items i JOIN item_tags t ON t.item_id = i.id
                 WHERE t.node_id = ?1 AND t.state = 'applied' AND i.status = 'filed'",
                [id],
                |r| r.get(0),
            )?;
            if filed > 0 {
                return Err(Error::InvalidOntology(format!(
                    "{filed} filed items are placed under '{name}'; move them first"
                )));
            }
            for &item in &tagged {
                clear_item_path(&tx, item)?;
                affected += tx.execute(
                    "UPDATE items SET status = 'inbox', assigned_by = NULL WHERE id = ?1",
                    [item],
                )?;
            }
        }
        affected += tx.execute(
            "UPDATE items SET status = 'inbox' WHERE status = 'proposed' AND id IN
             (SELECT item_id FROM suggestion_nodes WHERE node_id = ?1)",
            [id],
        )?;
        tx.execute(
            "DELETE FROM suggestions WHERE item_id IN
             (SELECT item_id FROM suggestion_nodes WHERE node_id = ?1)",
            [id],
        )?;
        tx.execute("DELETE FROM item_tags WHERE node_id = ?1", [id])?;
        tx.execute(
            "INSERT OR IGNORE INTO node_rejections(type_id, parent_id, alias)
             VALUES (?1, 0, ?2)",
            params![type_id, normalize_name(&name)],
        )?;
        tx.execute("DELETE FROM nodes WHERE id = ?1", [id])?;
        crate::catalog::refresh_fts(&tx, tagged)?;
        bump_rev(&tx)?;
        tx.commit()?;
        Ok(affected)
    }

    /// The values as a forest. Folder-level values sit under the values of the levels
    /// above them that their items (placed or suggested) have, so one value can appear
    /// under several parents; first-level values nobody uses and every other value
    /// (tags) are roots. Children are sorted by name; item counts (placed and
    /// suggested) are summed over each subtree.
    pub fn ontology_tree(&self) -> Result<Vec<TreeNode>> {
        let conn = self.conn();
        let paths = Paths::new(conn)?;
        let mut stmt =
            conn.prepare("SELECT id, type_id, name, status FROM nodes ORDER BY sort_name, id")?;
        let rows: Vec<(i64, String, String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let order: HashMap<i64, usize> = rows.iter().enumerate().map(|(i, r)| (r.0, i)).collect();

        #[derive(Default)]
        struct Trie {
            items: u64,
            suggested: u64,
            children: HashMap<i64, Trie>,
        }
        let mut root = Trie::default();
        for (sql, suggested) in [
            (
                "SELECT t.item_id, t.node_id FROM item_tags t JOIN nodes n ON n.id = t.node_id
                 JOIN node_types ty ON ty.id = n.type_id
                 WHERE t.state = 'applied' AND ty.hierarchical ORDER BY t.item_id, t.rowid",
                false,
            ),
            (
                "SELECT s.item_id, s.node_id FROM suggestion_nodes s ORDER BY s.item_id",
                true,
            ),
        ] {
            let pairs: Vec<(i64, i64)> = conn
                .prepare(sql)?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let mut i = 0;
            while i < pairs.len() {
                let item = pairs[i].0;
                let mut nodes = Vec::new();
                while i < pairs.len() && pairs[i].0 == item {
                    if let Some(&row) = order.get(&pairs[i].1) {
                        let (id, type_id, name, status) = &rows[row];
                        nodes.push(PathNode {
                            id: *id,
                            type_id: type_id.clone(),
                            name: name.clone(),
                            status: status.clone(),
                        });
                    }
                    i += 1;
                }
                let mut at = &mut root;
                for node in paths.order(nodes) {
                    at = at.children.entry(node.id).or_default();
                    if suggested {
                        at.suggested += 1;
                    } else {
                        at.items += 1;
                    }
                }
            }
        }
        let first = paths.levels().first().cloned();
        let levels: HashSet<&String> = paths.levels().iter().collect();
        for (id, type_id, ..) in &rows {
            if Some(type_id) == first.as_ref() || !levels.contains(type_id) {
                root.children.entry(*id).or_default();
            }
        }
        fn build(
            trie: Trie,
            rows: &[(i64, String, String, String)],
            order: &HashMap<i64, usize>,
        ) -> Vec<TreeNode> {
            let mut kids: Vec<(usize, TreeNode)> = trie
                .children
                .into_iter()
                .filter_map(|(id, t)| {
                    let row = *order.get(&id)?;
                    let (_, type_id, name, status) = &rows[row];
                    Some((
                        row,
                        TreeNode {
                            id,
                            type_id: type_id.clone(),
                            name: name.clone(),
                            status: status.clone(),
                            items: t.items,
                            suggested: t.suggested,
                            children: build(t, rows, order),
                        },
                    ))
                })
                .collect();
            kids.sort_by_key(|(row, _)| *row);
            kids.into_iter().map(|(_, n)| n).collect()
        }
        Ok(build(root, &rows, &order))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        let mut catalog = Catalog::open_in_memory().unwrap();
        catalog
            .sync_node_types(&["system", "edition", "category"].map(String::from))
            .unwrap();
        catalog
    }

    /// An item placed at `nodes`, with `status`.
    fn placed(c: &Catalog, uid: &str, nodes: &[i64], status: &str) -> i64 {
        c.conn()
            .execute(
                "INSERT INTO items(uid, title, status) VALUES (?1, 'x', ?2)",
                params![uid, status],
            )
            .unwrap();
        let id = c.conn().last_insert_rowid();
        set_item_path(c.conn(), id, nodes, "user").unwrap();
        id
    }

    #[test]
    fn old_aliases_are_renormalized_once() {
        let mut c = catalog();
        let id = c.node_create("system", "Йошкар", CONFIRMED).unwrap();
        // As version 1 stored it: `й` folded into `и`.
        let old = normalize::normalize_name_v1("Йошкар");
        c.conn()
            .execute_batch(&format!(
                "DELETE FROM node_aliases; INSERT INTO node_aliases VALUES ({id}, '{old}');
                 DELETE FROM meta WHERE key = 'normalize_version';"
            ))
            .unwrap();
        renormalize_aliases(c.conn()).unwrap();
        let aliases: Vec<String> = c
            .conn()
            .prepare("SELECT alias FROM node_aliases")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(aliases, [normalize_name("Йошкар")]);
        assert_ne!(aliases[0], old);
        assert!(c.node_find("system", "Иошкар").unwrap().is_none());
    }

    #[test]
    fn values_are_unique_per_type() {
        let mut c = catalog();
        c.node_create("system", "D&D", CONFIRMED).unwrap();
        c.node_create("edition", "5e", PROPOSED).unwrap();
        // The same name as another type is another value.
        c.node_create("category", "D&D", PROPOSED).unwrap();
        assert!(matches!(
            c.node_create("system", "d and d", PROPOSED),
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            c.node_create("nonsense", "X", PROPOSED),
            Err(Error::InvalidOntology(_))
        ));
        assert!(c.ontology_rev().unwrap() >= 3);
    }

    #[test]
    fn rename_keeps_old_alias_and_confirms() {
        let mut c = catalog();
        let id = c
            .node_create("system", "Dungeons and Dragons", PROPOSED)
            .unwrap();
        let rev = c.ontology_rev().unwrap();
        c.node_rename(id, "D&D").unwrap();
        let node = c.node_get(id).unwrap().unwrap();
        assert_eq!(node.name, "D&D");
        assert_eq!(node.status, CONFIRMED);
        assert!(node.aliases.contains(&"dungeons and dragons".to_owned()));
        assert_eq!(
            c.node_find("system", "Dungeons & Dragons").unwrap(),
            Some(id)
        );
        assert!(c.ontology_rev().unwrap() > rev);
    }

    #[test]
    fn merge_moves_places_and_aliases() {
        let mut c = catalog();
        let a = c.node_create("system", "D&D", CONFIRMED).unwrap();
        let b = c.node_create("system", "DnD Fifth", PROPOSED).unwrap();
        let e5 = c.node_create("edition", "5e", CONFIRMED).unwrap();
        let item = placed(&c, "i1", &[b, e5], "accepted");
        c.node_merge(&[b], a).unwrap();
        assert!(c.node_get(b).unwrap().is_none());
        let path: Vec<i64> = c.item_path(item).unwrap().iter().map(|n| n.id).collect();
        assert_eq!(path, [a, e5]);
        assert_eq!(c.node_find("system", "dnd fifth").unwrap(), Some(a));
        assert!(matches!(
            c.node_merge(&[e5], a),
            Err(Error::InvalidOntology(_))
        ));
    }

    #[test]
    fn reject_unplaces_and_remembers() {
        let mut c = catalog();
        let s = c.node_create("system", "Bogus", PROPOSED).unwrap();
        let e = c.node_create("edition", "1e", PROPOSED).unwrap();
        let item = placed(&c, "i1", &[s, e], "accepted");
        assert_eq!(c.node_reject(s).unwrap(), 1);
        assert!(c.node_get(s).unwrap().is_none());
        assert!(
            c.item_path(item).unwrap().is_empty(),
            "the whole place goes"
        );
        let status: String = c
            .conn()
            .query_row("SELECT status FROM items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(status, "inbox");
        let rejected: String = c
            .conn()
            .query_row("SELECT alias FROM node_rejections", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rejected, "bogus");
        // Filed items keep their place: the value cannot be rejected.
        let f = c.node_create("system", "Filed", CONFIRMED).unwrap();
        placed(&c, "i2", &[f], "filed");
        assert!(c.node_reject(f).is_err());
    }

    #[test]
    fn the_tree_follows_the_places_items_share() {
        let mut c = catalog();
        let dnd = c.node_create("system", "D&D", CONFIRMED).unwrap();
        let pf = c.node_create("system", "Pathfinder", CONFIRMED).unwrap();
        let unused = c.node_create("system", "Unused", CONFIRMED).unwrap();
        let e1 = c.node_create("edition", "1e", CONFIRMED).unwrap();
        let core = c.node_create("category", "Core", CONFIRMED).unwrap();
        placed(&c, "a", &[dnd, e1, core], "accepted");
        placed(&c, "b", &[pf, e1], "accepted");
        // Order given does not matter: places are read in level order.
        placed(&c, "c", &[core, dnd], "filed");
        let tree = c.ontology_tree().unwrap();
        let names: Vec<&str> = tree.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["D&D", "Pathfinder", "Unused"]);
        assert_eq!(tree[2].id, unused);
        let d = &tree[0];
        assert_eq!(d.items, 2);
        let kids: Vec<(&str, u64)> = d
            .children
            .iter()
            .map(|n| (n.name.as_str(), n.items))
            .collect();
        assert_eq!(kids, [("1e", 1), ("Core", 1)], "an optional level skipped");
        assert_eq!(d.children[0].children[0].name, "Core");
        // 1e is under both systems.
        assert_eq!(tree[1].children[0].id, e1);
        assert_eq!(
            c.node_resolve_path(&["D&D", "1e", "Core"]).unwrap(),
            Some(vec![dnd, e1, core])
        );
        assert_eq!(
            c.node_resolve_path(&["D&D", "Core"]).unwrap(),
            Some(vec![dnd, core])
        );
        assert_eq!(c.node_resolve_path(&["Nope"]).unwrap(), None);
    }
}
