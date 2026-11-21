//! Sidecars (design §3): `.archivist.json` in the folder of filed items' main files,
//! holding the user's decisions keyed by content hash, so a lost or conflicted catalog
//! can be rebuilt by a rescan. Written after filing when `filing.sidecars` is on (or
//! `auto` inside a sync folder); read by [`rebuild_from_sidecars`].

use crate::{
    catalog::{self, Catalog},
    filing::fsops,
    hash::ContentHash,
    library::write_atomic,
    ontology::{self, CONFIRMED},
    plan::parent_of,
    Result, META_DIR,
};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::Path,
};

/// File name of a sidecar.
pub const SIDECAR_FILE: &str = ".archivist.json";
/// Sidecar format written by this build.
pub const SIDECAR_FORMAT: u32 = 1;

/// A node by type and name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarNode {
    #[serde(rename = "type")]
    pub type_id: String,
    pub name: String,
}

/// One item's decisions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SidecarItem {
    pub uid: String,
    pub title: String,
    pub hashes: Vec<ContentHash>,
    /// Hierarchy path, outermost first.
    pub path: Vec<SidecarNode>,
    #[serde(default)]
    pub fields: Map<String, Value>,
    #[serde(default)]
    pub reading: String,
    #[serde(default)]
    pub tags: Vec<SidecarNode>,
}

/// A sidecar file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SidecarFile {
    pub format: u32,
    pub items: Vec<SidecarItem>,
}

/// What [`rebuild_from_sidecars`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SidecarReport {
    /// Sidecar files read.
    pub files: usize,
    /// Items whose decisions were restored.
    pub restored: usize,
    /// Sidecar items whose content is not in the catalog.
    pub unmatched: usize,
    /// `(path, message)` for unreadable sidecars.
    pub errors: Vec<(String, String)>,
}

/// Folder (relative) of an item's main file: its preferred blob's first present path.
pub(crate) fn item_folder(catalog: &Catalog, uid: &str) -> Result<Option<String>> {
    let path: Option<String> = catalog
        .conn()
        .prepare_cached(
            "SELECT l.path FROM items i JOIN blobs b ON b.item_id = i.id
             JOIN locations l ON l.hash = b.hash AND l.state = 'present'
             WHERE i.uid = ?1 ORDER BY b.preferred DESC, l.path LIMIT 1",
        )?
        .query_row([uid], |r| r.get(0))
        .optional()?;
    Ok(path.map(|p| parent_of(&p).to_owned()))
}

fn node_refs(catalog: &Catalog, ids: impl IntoIterator<Item = i64>) -> Result<Vec<SidecarNode>> {
    let mut out = Vec::new();
    for id in ids {
        for node in catalog.node_path(id)? {
            out.push(SidecarNode {
                type_id: node.type_id,
                name: node.name,
            });
        }
    }
    Ok(out)
}

fn sidecar_item(catalog: &Catalog, uid: &str) -> Result<Option<SidecarItem>> {
    let conn = catalog.conn();
    let row: Option<(i64, String, Option<i64>, String, String)> = conn
        .prepare_cached("SELECT id, title, leaf_node, fields, reading FROM items WHERE uid = ?1")?
        .query_row([uid], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .optional()?;
    let Some((id, title, leaf, fields, reading)) = row else {
        return Ok(None);
    };
    let hashes = conn
        .prepare_cached("SELECT hash FROM blobs WHERE item_id = ?1 ORDER BY preferred DESC, hash")?
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<ContentHash>>>()?;
    let tags: Vec<i64> = conn
        .prepare_cached("SELECT node_id FROM item_tags WHERE item_id = ?1 ORDER BY node_id")?
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut tag_nodes = Vec::new();
    for tag in tags {
        // A free tag is its own node (no hierarchy); keep only the leaf.
        if let Some(node) = node_refs(catalog, [tag])?.pop() {
            tag_nodes.push(node);
        }
    }
    Ok(Some(SidecarItem {
        uid: uid.to_owned(),
        title,
        hashes,
        path: node_refs(catalog, leaf)?,
        fields: match serde_json::from_str(&fields) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        },
        reading,
        tags: tag_nodes,
    }))
}

/// Rewrite the sidecars of `folders` (relative) from the catalog: one entry per filed
/// item whose main file is directly in the folder; a folder without any loses its
/// sidecar. Returns the number of sidecars written.
pub(crate) fn write_folders(
    catalog: &Catalog,
    root: &Path,
    folders: &BTreeSet<String>,
) -> Result<usize> {
    let mut by_folder: BTreeMap<String, Vec<String>> = BTreeMap::new();
    {
        let mut stmt = catalog.conn().prepare(
            "SELECT i.uid, (SELECT l.path FROM blobs b
                            JOIN locations l ON l.hash = b.hash AND l.state = 'present'
                            WHERE b.item_id = i.id ORDER BY b.preferred DESC, l.path LIMIT 1)
             FROM items i WHERE i.status = 'filed' ORDER BY i.uid",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })?;
        for row in rows {
            let (uid, path) = row?;
            if let Some(path) = path {
                let folder = parent_of(&path).to_owned();
                if folders.contains(&folder) {
                    by_folder.entry(folder).or_default().push(uid);
                }
            }
        }
    }
    let mut written = 0;
    for folder in folders {
        let file = fsops::abs_path(root, &format!("{folder}/{SIDECAR_FILE}"));
        let uids = by_folder.get(folder).map(Vec::as_slice).unwrap_or_default();
        if uids.is_empty() {
            match fs::remove_file(fsops::long_path(&file)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            continue;
        }
        if !fsops::long_path(&fsops::abs_path(root, folder)).is_dir() {
            continue;
        }
        let mut items = Vec::new();
        for uid in uids {
            if let Some(item) = sidecar_item(catalog, uid)? {
                items.push(item);
            }
        }
        let sidecar = SidecarFile {
            format: SIDECAR_FORMAT,
            items,
        };
        let text = serde_json::to_vec_pretty(&sidecar).expect("sidecar serializes");
        write_atomic(&fsops::long_path(&file), &text)?;
        written += 1;
    }
    Ok(written)
}

/// Find a node of `type_id` named `name` under `parent`, creating it (confirmed).
fn ensure_node(
    catalog: &mut Catalog,
    type_id: &str,
    parent: Option<i64>,
    name: &str,
) -> Result<i64> {
    if let Some(id) = catalog.node_find(type_id, parent, name)? {
        return Ok(id);
    }
    catalog.node_create(type_id, parent, name, CONFIRMED)
}

/// Read every sidecar in the library and restore its decisions onto the items holding
/// the same content (matched by hash): uid, title, fields, reading status, hierarchy
/// path (nodes are created as needed), free tags; the item becomes `filed`. Content
/// split over several items is joined. Items the user already decided are left alone.
pub fn rebuild_from_sidecars(catalog: &mut Catalog, root: &Path) -> Result<SidecarReport> {
    let mut report = SidecarReport::default();
    let mut walker = walkdir::WalkDir::new(root).follow_links(false).into_iter();
    let mut files = Vec::new();
    while let Some(entry) = walker.next() {
        let Ok(entry) = entry else { continue };
        if entry.file_type().is_dir() && entry.depth() > 0 {
            let name = entry.file_name().to_string_lossy();
            if name == META_DIR || entry.path().join(META_DIR).is_dir() {
                walker.skip_current_dir();
            }
            continue;
        }
        if entry.file_type().is_file() && entry.file_name() == SIDECAR_FILE {
            files.push(entry.into_path());
        }
    }
    files.sort();
    for file in files {
        let shown = file
            .strip_prefix(root)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let parsed = fs::read(&file)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                serde_json::from_slice::<SidecarFile>(&bytes).map_err(|e| e.to_string())
            });
        let sidecar = match parsed {
            Ok(sidecar) if sidecar.format <= SIDECAR_FORMAT => sidecar,
            Ok(sidecar) => {
                report
                    .errors
                    .push((shown, format!("unsupported format {}", sidecar.format)));
                continue;
            }
            Err(message) => {
                report.errors.push((shown, message));
                continue;
            }
        };
        report.files += 1;
        for item in sidecar.items {
            if restore_item(catalog, &item)? {
                report.restored += 1;
            } else {
                report.unmatched += 1;
            }
        }
    }
    Ok(report)
}

fn restore_item(catalog: &mut Catalog, item: &SidecarItem) -> Result<bool> {
    // Items currently holding the content.
    let mut owners: Vec<(i64, String, String)> = Vec::new();
    let mut roles: HashMap<ContentHash, String> = HashMap::new();
    for hash in &item.hashes {
        let row: Option<(Option<i64>, String)> = catalog
            .conn()
            .prepare_cached("SELECT item_id, role FROM blobs WHERE hash = ?1")?
            .query_row([hash], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        if let Some((Some(owner), role)) = row {
            roles.insert(*hash, role);
            if !owners.iter().any(|(id, _, _)| *id == owner) {
                let (uid, status): (String, String) = catalog.conn().query_row(
                    "SELECT uid, status FROM items WHERE id = ?1",
                    [owner],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                owners.push((owner, uid, status));
            }
        }
    }
    let Some((target, _, _)) = owners.first().cloned() else {
        return Ok(false);
    };
    if owners
        .iter()
        .any(|(_, _, status)| !matches!(status.as_str(), "inbox" | "proposed"))
    {
        return Ok(true); // decided in this catalog already
    }
    // The hierarchy path.
    let mut parent = None;
    for node in &item.path {
        let known: bool = catalog.conn().query_row(
            "SELECT count(*) > 0 FROM node_types WHERE id = ?1 AND hierarchical = 1",
            [&node.type_id],
            |r| r.get(0),
        )?;
        if !known {
            break;
        }
        match ensure_node(catalog, &node.type_id, parent, &node.name) {
            Ok(id) => parent = Some(id),
            Err(e) => {
                tracing::debug!(error = %e, "sidecar path node not restored");
                break;
            }
        }
    }
    let mut tag_ids = Vec::new();
    for tag in &item.tags {
        catalog.conn().execute(
            "INSERT OR IGNORE INTO node_types(id, label, parent_type, hierarchical)
             VALUES (?1, ?1, NULL, 0)",
            [&tag.type_id],
        )?;
        if let Ok(id) = ensure_node(catalog, &tag.type_id, None, &tag.name) {
            tag_ids.push(id);
        }
    }
    let tx = catalog.conn_mut().transaction()?;
    let sources: Vec<i64> = owners.iter().skip(1).map(|(id, _, _)| *id).collect();
    if !sources.is_empty() {
        let role_refs: HashMap<ContentHash, &str> =
            roles.iter().map(|(h, r)| (*h, r.as_str())).collect();
        crate::review::join_items(
            &tx,
            target,
            &sources,
            &role_refs,
            item.hashes.first().copied(),
        )?;
    }
    let uid_free: bool = tx.query_row(
        "SELECT count(*) = 0 FROM items WHERE uid = ?1 AND id != ?2",
        params![item.uid, target],
        |r| r.get(0),
    )?;
    if uid_free {
        tx.execute(
            "UPDATE items SET uid = ?2 WHERE id = ?1",
            params![target, item.uid],
        )?;
    }
    tx.execute(
        "UPDATE items SET title = ?2, fields = ?3, reading = ?4, leaf_node = ?5,
           status = 'filed', assigned_by = 'user', grouping = 'user' WHERE id = ?1",
        params![
            target,
            item.title,
            Value::Object(item.fields.clone()).to_string(),
            if item.reading.is_empty() {
                "unmarked"
            } else {
                item.reading.as_str()
            },
            parent
        ],
    )?;
    tx.execute("DELETE FROM suggestions WHERE item_id = ?1", [target])?;
    for tag in tag_ids {
        tx.execute(
            "INSERT OR IGNORE INTO item_tags(item_id, node_id) VALUES (?1, ?2)",
            params![target, tag],
        )?;
    }
    catalog::refresh_fts(&tx, [target])?;
    ontology::bump_rev(&tx)?;
    tx.commit()?;
    Ok(true)
}
