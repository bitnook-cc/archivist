//! The tag ontology (design §4, §6.2, §6.4): typed, hierarchical nodes with aliases.
//!
//! Nodes are `proposed` (created by analysis, shown with a `?` until reviewed) or
//! `confirmed` (created, edited or accepted by the user). Every change bumps the
//! `ontology_rev` counter in `meta`, so the UI can cheaply tell when to refetch.
//!
//! Parent constraints follow `node_types.parent_type`: a node's parent must be of its
//! parent type or of a type further up the chain (optional levels may be skipped);
//! top-level and free-tag types have no parent.

pub mod normalize;

use crate::{catalog::Catalog, Error, Result};
use normalize::normalize_name;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::HashMap;

pub const PROPOSED: &str = "proposed";
pub const CONFIRMED: &str = "confirmed";

/// `meta` key of the ontology revision counter.
pub const META_ONTOLOGY_REV: &str = "ontology_rev";

/// A node with its aliases.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NodeInfo {
    pub id: i64,
    pub type_id: String,
    pub parent_id: Option<i64>,
    pub name: String,
    /// `proposed` | `confirmed`.
    pub status: String,
    /// Normalized aliases (including the normalized name).
    pub aliases: Vec<String>,
}

/// A node in [`Catalog::ontology_tree`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TreeNode {
    pub id: i64,
    pub type_id: String,
    pub name: String,
    /// `proposed` | `confirmed`.
    pub status: String,
    /// Items assigned to this node or a descendant.
    pub items: u64,
    /// Items with a pending suggestion for this node or a descendant.
    pub suggested: u64,
    pub children: Vec<TreeNode>,
}

/// One step of a node path, outermost first.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PathNode {
    pub id: i64,
    pub type_id: String,
    pub name: String,
    pub status: String,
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

/// The ancestor chain of `node` (outermost first, ending with `node`).
pub(crate) fn node_path(conn: &Connection, node: i64) -> Result<Vec<PathNode>> {
    let mut stmt = conn
        .prepare_cached("SELECT id, type_id, name, status, parent_id FROM nodes WHERE id = ?1")?;
    let mut path = Vec::new();
    let mut next = Some(node);
    while let Some(id) = next {
        let row = stmt
            .query_row([id], |r| {
                Ok((
                    PathNode {
                        id: r.get(0)?,
                        type_id: r.get(1)?,
                        name: r.get(2)?,
                        status: r.get(3)?,
                    },
                    r.get::<_, Option<i64>>(4)?,
                ))
            })
            .optional()?;
        let Some((step, parent)) = row else { break };
        path.push(step);
        next = parent;
        if path.len() > 64 {
            break; // a cycle would be a bug; never loop forever on user data
        }
    }
    path.reverse();
    Ok(path)
}

fn node_row(conn: &Connection, id: i64) -> Result<(String, Option<i64>, String, String)> {
    conn.prepare_cached("SELECT type_id, parent_id, name, status FROM nodes WHERE id = ?1")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()?
        .ok_or(Error::NodeNotFound(id))
}

/// Types a node of `type_id` may hang under (its parent type and that type's
/// ancestors), nearest first, plus whether the type is part of the hierarchy.
fn allowed_parent_types(conn: &Connection, type_id: &str) -> Result<(Vec<String>, bool)> {
    let mut stmt =
        conn.prepare_cached("SELECT parent_type, hierarchical FROM node_types WHERE id = ?1")?;
    let (mut parent, hierarchical): (Option<String>, bool) = stmt
        .query_row([type_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or_else(|| Error::InvalidOntology(format!("unknown node type '{type_id}'")))?;
    let mut chain = Vec::new();
    while let Some(t) = parent {
        if chain.contains(&t) || chain.len() > 32 {
            break;
        }
        chain.push(t.clone());
        parent = stmt
            .query_row([&t], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .flatten();
    }
    Ok((chain, hierarchical))
}

/// Check that a node of `type_id` may sit under `parent`.
pub(crate) fn check_parent(conn: &Connection, type_id: &str, parent: Option<i64>) -> Result<()> {
    let (allowed, hierarchical) = allowed_parent_types(conn, type_id)?;
    match parent {
        None if allowed.is_empty() || !hierarchical => Ok(()),
        None => Err(Error::InvalidOntology(format!(
            "a {type_id} must be placed under a {}",
            allowed[0]
        ))),
        Some(_) if !hierarchical => Err(Error::InvalidOntology(format!(
            "{type_id} is a free tag type and cannot have a parent"
        ))),
        Some(p) => {
            let (parent_type, ..) = node_row(conn, p)?;
            if allowed.contains(&parent_type) {
                Ok(())
            } else {
                Err(Error::InvalidOntology(format!(
                    "a {type_id} cannot be placed under a {parent_type}"
                )))
            }
        }
    }
}

/// A sibling (same type and parent) whose aliases include the normalized `name`.
pub(crate) fn find_sibling(
    conn: &Connection,
    type_id: &str,
    parent: Option<i64>,
    name: &str,
) -> Result<Option<i64>> {
    let alias = normalize_name(name);
    Ok(conn
        .prepare_cached(
            "SELECT n.id FROM nodes n JOIN node_aliases a ON a.node_id = n.id
             WHERE n.type_id = ?1 AND n.parent_id IS ?2 AND a.alias = ?3
             ORDER BY n.status = 'confirmed' DESC, n.id LIMIT 1",
        )?
        .query_row(params![type_id, parent, alias], |r| r.get(0))
        .optional()?)
}

/// Insert a node (no parent checks) and its normalized name as an alias. A name that
/// already exists there is an [`Error::Conflict`], not a raw SQLite error.
pub(crate) fn insert_node(
    conn: &Connection,
    type_id: &str,
    parent: Option<i64>,
    name: &str,
    status: &str,
) -> Result<i64> {
    let inserted = conn
        .prepare_cached(
            "INSERT INTO nodes(type_id, parent_id, name, sort_name, status) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?
        .execute(params![type_id, parent, name, normalize_name(name), status]);
    match inserted {
        Ok(_) => {}
        Err(rusqlite::Error::SqliteFailure(e, _))
            if e.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            return Err(Error::Conflict(format!(
                "a {type_id} named '{name}' already exists there"
            )));
        }
        Err(e) => return Err(e.into()),
    }
    let id = conn.last_insert_rowid();
    add_alias(conn, id, name)?;
    Ok(id)
}

/// `node_rejections.parent_id` for a parent: the node id, or 0 at the top level.
pub(crate) fn rejection_parent(parent: Option<i64>) -> i64 {
    parent.unwrap_or(0)
}

/// Forget a rejected name under `parent`: an explicit user action on that name
/// overrides the rejection.
pub(crate) fn clear_rejection(
    conn: &Connection,
    type_id: &str,
    parent: Option<i64>,
    name: &str,
) -> Result<()> {
    conn.prepare_cached(
        "DELETE FROM node_rejections WHERE type_id = ?1 AND parent_id = ?2 AND alias = ?3",
    )?
    .execute(params![
        type_id,
        rejection_parent(parent),
        normalize_name(name)
    ])?;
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

/// Confirm a node and all its ancestors.
pub(crate) fn confirm_path(conn: &Connection, node: i64) -> Result<bool> {
    let changed = conn.execute(
        "WITH RECURSIVE up(id) AS (
           SELECT ?1 UNION SELECT n.parent_id FROM nodes n JOIN up ON n.id = up.id
           WHERE n.parent_id IS NOT NULL)
         UPDATE nodes SET status = 'confirmed'
         WHERE id IN (SELECT id FROM up) AND status != 'confirmed'",
        [node],
    )?;
    Ok(changed > 0)
}

/// `node` and all its descendants, deepest first.
fn subtree(conn: &Connection, node: i64) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(
        "WITH RECURSIVE sub(id, depth) AS (
           SELECT ?1, 0 UNION ALL
           SELECT n.id, sub.depth + 1 FROM nodes n JOIN sub ON n.parent_id = sub.id
           WHERE sub.depth < 64)
         SELECT id FROM sub ORDER BY depth DESC",
    )?;
    let ids = stmt
        .query_map([node], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    Ok(ids)
}

/// Merge `source` into `into` (same type): children move over (recursively merging
/// same-named ones), items, suggestions and tags are re-pointed, and the source's
/// name and aliases become aliases of `into`.
fn merge_one(conn: &Connection, source: i64, into: i64) -> Result<()> {
    if source == into {
        return Ok(());
    }
    let children: Vec<(i64, String, String)> = conn
        .prepare_cached("SELECT id, type_id, name FROM nodes WHERE parent_id = ?1")?
        .query_map([source], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (child, type_id, name) in children {
        match find_sibling(conn, &type_id, Some(into), &name)? {
            Some(existing) if existing != child => merge_one(conn, child, existing)?,
            _ => {
                conn.prepare_cached("UPDATE nodes SET parent_id = ?2 WHERE id = ?1")?
                    .execute(params![child, into])?;
            }
        }
    }
    conn.prepare_cached("UPDATE items SET leaf_node = ?2 WHERE leaf_node = ?1")?
        .execute(params![source, into])?;
    conn.prepare_cached("UPDATE suggestions SET leaf_node = ?2 WHERE leaf_node = ?1")?
        .execute(params![source, into])?;
    // Tags move over; where the item has both, applied wins over removed.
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
        "INSERT OR IGNORE INTO node_aliases(node_id, alias)
         SELECT ?2, alias FROM node_aliases WHERE node_id = ?1",
    )?
    .execute(params![source, into])?;
    conn.prepare_cached("DELETE FROM nodes WHERE id = ?1")?
        .execute([source])?;
    Ok(())
}

impl Catalog {
    /// Find a node by its path of names or aliases from the top (`["D&D", "5e"]`),
    /// whatever the node types.
    pub fn node_resolve_path(&self, names: &[&str]) -> Result<Option<i64>> {
        let mut stmt = self.conn().prepare_cached(
            "SELECT n.id FROM nodes n JOIN node_aliases a ON a.node_id = n.id
             WHERE n.parent_id IS ?1 AND a.alias = ?2
             ORDER BY n.status = 'confirmed' DESC, n.id LIMIT 1",
        )?;
        let mut parent: Option<i64> = None;
        for name in names {
            let found: Option<i64> = stmt
                .query_row(params![parent, normalize_name(name)], |r| r.get(0))
                .optional()?;
            match found {
                Some(id) => parent = Some(id),
                None => return Ok(None),
            }
        }
        Ok(parent)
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
        let Ok((type_id, parent_id, name, status)) = node_row(conn, id) else {
            return Ok(None);
        };
        let aliases = conn
            .prepare_cached("SELECT alias FROM node_aliases WHERE node_id = ?1 ORDER BY alias")?
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(NodeInfo {
            id,
            type_id,
            parent_id,
            name,
            status,
            aliases,
        }))
    }

    /// The node path from the top level down to `id`.
    pub fn node_path(&self, id: i64) -> Result<Vec<PathNode>> {
        node_path(self.conn(), id)
    }

    /// Find a node of `type_id` under `parent` by name or alias (normalized).
    pub fn node_find(&self, type_id: &str, parent: Option<i64>, name: &str) -> Result<Option<i64>> {
        find_sibling(self.conn(), type_id, parent, name)
    }

    /// Create a node. Fails if the parent constraint is violated or a sibling already
    /// has that name or alias.
    pub fn node_create(
        &mut self,
        type_id: &str,
        parent: Option<i64>,
        name: &str,
        status: &str,
    ) -> Result<i64> {
        let name = name.trim();
        if normalize_name(name).is_empty() {
            return Err(Error::InvalidOntology("node names cannot be empty".into()));
        }
        if status != PROPOSED && status != CONFIRMED {
            return Err(Error::InvalidOntology(format!("unknown status '{status}'")));
        }
        let tx = self.conn_mut().transaction()?;
        check_parent(&tx, type_id, parent)?;
        if find_sibling(&tx, type_id, parent, name)?.is_some() {
            return Err(Error::Conflict(format!(
                "a {type_id} named '{name}' already exists there"
            )));
        }
        let id = insert_node(&tx, type_id, parent, name, status)?;
        clear_rejection(&tx, type_id, parent, name)?;
        bump_rev(&tx)?;
        tx.commit()?;
        Ok(id)
    }

    /// Rename a node. The old name stays an alias, so values that matched it still do.
    /// Renaming confirms the node.
    pub fn node_rename(&mut self, id: i64, name: &str) -> Result<()> {
        let name = name.trim();
        if normalize_name(name).is_empty() {
            return Err(Error::InvalidOntology("node names cannot be empty".into()));
        }
        let tx = self.conn_mut().transaction()?;
        let (type_id, parent, ..) = node_row(&tx, id)?;
        if let Some(other) = find_sibling(&tx, &type_id, parent, name)? {
            if other != id {
                return Err(Error::Conflict(format!(
                    "a {type_id} named '{name}' already exists there; merge instead"
                )));
            }
        }
        tx.execute(
            "UPDATE nodes SET name = ?2, sort_name = ?3, status = 'confirmed' WHERE id = ?1",
            params![id, name, normalize_name(name)],
        )?;
        add_alias(&tx, id, name)?;
        clear_rejection(&tx, &type_id, parent, name)?;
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

    /// Merge `sources` into `into`. All must have the same type, and `into` must not be
    /// inside any source. Source names become aliases; items and suggestions are
    /// re-pointed; same-named children are merged recursively. Confirms `into`.
    pub fn node_merge(&mut self, sources: &[i64], into: i64) -> Result<()> {
        let tx = self.conn_mut().transaction()?;
        let (into_type, ..) = node_row(&tx, into)?;
        let into_path: Vec<i64> = node_path(&tx, into)?.iter().map(|n| n.id).collect();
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
            if into_path.contains(&source) {
                return Err(Error::InvalidOntology(
                    "cannot merge a node into its own descendant".into(),
                ));
            }
            merge_one(&tx, source, into)?;
        }
        confirm_path(&tx, into)?;
        crate::catalog::refresh_fts_under(&tx, into)?;
        bump_rev(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Move a node (with its subtree) under a new parent. Confirms the node.
    pub fn node_move(&mut self, id: i64, new_parent: Option<i64>) -> Result<()> {
        let tx = self.conn_mut().transaction()?;
        let (type_id, _, name, _) = node_row(&tx, id)?;
        check_parent(&tx, &type_id, new_parent)?;
        if let Some(parent) = new_parent {
            if node_path(&tx, parent)?.iter().any(|n| n.id == id) {
                return Err(Error::InvalidOntology(
                    "cannot move a node under its own descendant".into(),
                ));
            }
        }
        if let Some(other) = find_sibling(&tx, &type_id, new_parent, &name)? {
            if other != id {
                return Err(Error::Conflict(format!(
                    "a {type_id} named '{name}' already exists there; merge instead"
                )));
            }
        }
        tx.execute(
            "UPDATE nodes SET parent_id = ?2, status = 'confirmed' WHERE id = ?1",
            params![id, new_parent],
        )?;
        confirm_path(&tx, id)?;
        crate::catalog::refresh_fts_under(&tx, id)?;
        bump_rev(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Confirm a node (and its ancestors).
    pub fn node_confirm(&mut self, id: i64) -> Result<()> {
        let tx = self.conn_mut().transaction()?;
        node_row(&tx, id)?;
        confirm_path(&tx, id)?;
        bump_rev(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Reject a node and its subtree: the nodes are deleted, items assigned or
    /// suggested under them fall back to unassigned (`inbox`), and the node's name is
    /// remembered under its parent so analysis does not propose it there again (the
    /// same name under another parent is unaffected; creating or assigning the name
    /// explicitly clears the rejection). Fails if filed items would be affected.
    /// Returns the number of items affected.
    pub fn node_reject(&mut self, id: i64) -> Result<usize> {
        let tx = self.conn_mut().transaction()?;
        let (type_id, parent, name, _) = node_row(&tx, id)?;
        let ids = subtree(&tx, id)?;
        let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        let filed: i64 = tx.query_row(
            &format!("SELECT count(*) FROM items WHERE status = 'filed' AND leaf_node IN ({list})"),
            [],
            |r| r.get(0),
        )?;
        if filed > 0 {
            return Err(Error::InvalidOntology(format!(
                "{filed} filed items are placed under '{name}'; move them first"
            )));
        }
        let unplaced: Vec<i64> = tx
            .prepare(&format!("SELECT id FROM items WHERE leaf_node IN ({list})"))?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut affected = tx.execute(
            &format!(
                "UPDATE items SET leaf_node = NULL, status = 'inbox', assigned_by = NULL
                 WHERE leaf_node IN ({list})"
            ),
            [],
        )?;
        crate::catalog::refresh_fts(&tx, unplaced)?;
        affected += tx.execute(
            &format!(
                "UPDATE items SET status = 'inbox' WHERE status = 'proposed' AND id IN
                 (SELECT item_id FROM suggestions WHERE leaf_node IN ({list}))"
            ),
            [],
        )?;
        tx.execute(
            &format!("DELETE FROM suggestions WHERE leaf_node IN ({list})"),
            [],
        )?;
        tx.execute(
            &format!("DELETE FROM item_tags WHERE node_id IN ({list})"),
            [],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO node_rejections(type_id, parent_id, alias)
             VALUES (?1, ?2, ?3)",
            params![type_id, rejection_parent(parent), normalize_name(&name)],
        )?;
        let mut delete = tx.prepare_cached("DELETE FROM nodes WHERE id = ?1")?;
        for node in &ids {
            delete.execute([node])?;
        }
        drop(delete);
        bump_rev(&tx)?;
        tx.commit()?;
        Ok(affected)
    }

    /// The whole ontology as a forest, children sorted by name, with item counts
    /// (assigned and suggested) summed over each subtree.
    pub fn ontology_tree(&self) -> Result<Vec<TreeNode>> {
        let conn = self.conn();
        let counts = |sql: &str| -> Result<HashMap<i64, u64>> {
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
            let mut out = HashMap::new();
            for row in rows {
                let (id, n) = row?;
                out.insert(id, u64::try_from(n).unwrap_or(0));
            }
            Ok(out)
        };
        let items = counts(
            "SELECT leaf_node, count(*) FROM items WHERE leaf_node IS NOT NULL GROUP BY leaf_node",
        )?;
        let suggested = counts(
            "SELECT leaf_node, count(*) FROM suggestions WHERE leaf_node IS NOT NULL GROUP BY leaf_node",
        )?;
        let mut stmt = conn.prepare(
            "SELECT id, type_id, parent_id, name, status FROM nodes ORDER BY sort_name, id",
        )?;
        let rows: Vec<(i64, String, Option<i64>, String, String)> = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut children: HashMap<Option<i64>, Vec<usize>> = HashMap::new();
        for (index, row) in rows.iter().enumerate() {
            children.entry(row.2).or_default().push(index);
        }
        fn build(
            index: usize,
            rows: &[(i64, String, Option<i64>, String, String)],
            children: &HashMap<Option<i64>, Vec<usize>>,
            items: &HashMap<i64, u64>,
            suggested: &HashMap<i64, u64>,
            depth: usize,
        ) -> TreeNode {
            let (id, type_id, _, name, status) = &rows[index];
            let kids: Vec<TreeNode> = if depth > 64 {
                Vec::new()
            } else {
                children
                    .get(&Some(*id))
                    .map(|list| {
                        list.iter()
                            .map(|&c| build(c, rows, children, items, suggested, depth + 1))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            TreeNode {
                id: *id,
                type_id: type_id.clone(),
                name: name.clone(),
                status: status.clone(),
                items: items.get(id).copied().unwrap_or(0)
                    + kids.iter().map(|k| k.items).sum::<u64>(),
                suggested: suggested.get(id).copied().unwrap_or(0)
                    + kids.iter().map(|k| k.suggested).sum::<u64>(),
                children: kids,
            }
        }
        Ok(children
            .get(&None)
            .map(|roots| {
                roots
                    .iter()
                    .map(|&r| build(r, &rows, &children, &items, &suggested, 0))
                    .collect()
            })
            .unwrap_or_default())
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

    #[test]
    fn old_aliases_are_renormalized_once() {
        let mut c = catalog();
        let id = c.node_create("system", None, "Йошкар", CONFIRMED).unwrap();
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
        assert!(c.node_find("system", None, "Иошкар").unwrap().is_none());
    }

    #[test]
    fn create_enforces_parents_and_uniqueness() {
        let mut c = catalog();
        let dnd = c.node_create("system", None, "D&D", CONFIRMED).unwrap();
        assert!(matches!(
            c.node_create("edition", None, "5e", PROPOSED),
            Err(Error::InvalidOntology(_))
        ));
        let e5 = c.node_create("edition", Some(dnd), "5e", PROPOSED).unwrap();
        // Skipping the optional edition level is allowed; the reverse is not.
        c.node_create("category", Some(dnd), "Core Rules", PROPOSED)
            .unwrap();
        assert!(matches!(
            c.node_create("system", Some(e5), "X", PROPOSED),
            Err(Error::InvalidOntology(_))
        ));
        assert!(matches!(
            c.node_create("system", None, "d and d", PROPOSED),
            Err(Error::Conflict(_))
        ));
        assert!(c.ontology_rev().unwrap() >= 3);
    }

    #[test]
    fn rename_keeps_old_alias_and_confirms() {
        let mut c = catalog();
        let id = c
            .node_create("system", None, "Dungeons and Dragons", PROPOSED)
            .unwrap();
        let rev = c.ontology_rev().unwrap();
        c.node_rename(id, "D&D").unwrap();
        let node = c.node_get(id).unwrap().unwrap();
        assert_eq!(node.name, "D&D");
        assert_eq!(node.status, CONFIRMED);
        assert!(node.aliases.contains(&"dungeons and dragons".to_owned()));
        assert_eq!(
            c.node_find("system", None, "Dungeons & Dragons").unwrap(),
            Some(id)
        );
        assert!(c.ontology_rev().unwrap() > rev);
    }

    #[test]
    fn merge_moves_children_and_aliases() {
        let mut c = catalog();
        let a = c.node_create("system", None, "D&D", CONFIRMED).unwrap();
        let b = c
            .node_create("system", None, "DnD Fifth", PROPOSED)
            .unwrap();
        let a5 = c.node_create("edition", Some(a), "5e", CONFIRMED).unwrap();
        let b5 = c.node_create("edition", Some(b), "5E", PROPOSED).unwrap();
        let b4 = c.node_create("edition", Some(b), "4e", PROPOSED).unwrap();
        c.conn()
            .execute(
                "INSERT INTO items(uid, title, leaf_node) VALUES ('i1', 'x', ?1)",
                [b5],
            )
            .unwrap();
        c.node_merge(&[b], a).unwrap();
        assert!(c.node_get(b).unwrap().is_none());
        assert!(c.node_get(b5).unwrap().is_none(), "same-named child merged");
        assert_eq!(c.node_get(b4).unwrap().unwrap().parent_id, Some(a));
        let leaf: i64 = c
            .conn()
            .query_row("SELECT leaf_node FROM items WHERE uid = 'i1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(leaf, a5);
        assert_eq!(c.node_find("system", None, "dnd fifth").unwrap(), Some(a));
        assert!(matches!(
            c.node_merge(&[a5], a),
            Err(Error::InvalidOntology(_))
        ));
    }

    #[test]
    fn reject_unassigns_and_remembers() {
        let mut c = catalog();
        let s = c.node_create("system", None, "Bogus", PROPOSED).unwrap();
        let e = c.node_create("edition", Some(s), "1e", PROPOSED).unwrap();
        c.conn()
            .execute(
                "INSERT INTO items(uid, title, leaf_node, status) VALUES ('i1', 'x', ?1, 'accepted')",
                [e],
            )
            .unwrap();
        assert_eq!(c.node_reject(s).unwrap(), 1);
        assert!(c.node_get(s).unwrap().is_none());
        let (leaf, status): (Option<i64>, String) = c
            .conn()
            .query_row("SELECT leaf_node, status FROM items", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((leaf, status.as_str()), (None, "inbox"));
        let rejected: String = c
            .conn()
            .query_row("SELECT alias FROM node_rejections", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rejected, "bogus");
    }

    #[test]
    fn move_checks_cycles_and_types() {
        let mut c = catalog();
        let a = c.node_create("system", None, "A", CONFIRMED).unwrap();
        let b = c.node_create("system", None, "B", CONFIRMED).unwrap();
        let e = c.node_create("edition", Some(a), "1e", PROPOSED).unwrap();
        c.node_move(e, Some(b)).unwrap();
        assert_eq!(c.node_get(e).unwrap().unwrap().parent_id, Some(b));
        assert!(c.node_move(a, Some(e)).is_err());
        let tree = c.ontology_tree().unwrap();
        assert_eq!(tree.len(), 2);
        assert_eq!(tree[1].children[0].name, "1e");
    }
}
