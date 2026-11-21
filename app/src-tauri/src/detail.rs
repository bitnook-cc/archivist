//! Ontology data for item rows and the inspector: breadcrumbs (`path`) and "Why
//! here?" clues (`signals`), layered on top of `items.rs` results.
//!
//! Proposed items show their *suggested* place and the reasons behind it; placed
//! items show their node path and the clues in their file's path.
//!
//! TODO(core): a public reader for stored signals and free tags (`item_tags`) would
//! let the inspector show embedded metadata and tags for placed items too.

use crate::{
    clues,
    dto::{Item, ItemSummary, NodeRef},
    items::db_err,
};
use archivist_core::{catalog::ItemDetail, Catalog};
use std::collections::HashMap;

type Res<T> = Result<T, String>;

/// Memoized node paths (many rows share a series).
#[derive(Default)]
pub struct PathCache(HashMap<i64, Vec<NodeRef>>);

impl PathCache {
    pub fn refs(&mut self, catalog: &Catalog, node: i64) -> Res<Vec<NodeRef>> {
        if let Some(p) = self.0.get(&node) {
            return Ok(p.clone());
        }
        let path: Vec<NodeRef> = catalog
            .node_path(node)
            .map_err(db_err)?
            .into_iter()
            .map(|n| NodeRef {
                id: n.id,
                kind: n.type_id,
                name: n.name,
            })
            .collect();
        self.0.insert(node, path.clone());
        Ok(path)
    }
}

/// Path of the item's main file: the preferred blob's first present location, else
/// its first online-only file that was never read (a placeholder item).
pub fn main_file(d: &ItemDetail) -> Option<&str> {
    let mut blobs: Vec<_> = d.blobs.iter().filter(|b| !b.locations.is_empty()).collect();
    blobs.sort_by_key(|b| !b.preferred);
    blobs
        .iter()
        .find_map(|b| {
            b.locations
                .iter()
                .find(|l| l.state == "present")
                .or_else(|| b.locations.first())
                .map(|l| l.path.as_str())
        })
        .or_else(|| d.placeholders.first().map(|l| l.path.as_str()))
}

/// Fill `path` of item rows (suggested place for proposed items).
pub fn fill_paths(catalog: &Catalog, rows: &mut [ItemSummary]) -> Res<()> {
    let mut cache = PathCache::default();
    for row in rows {
        if !row.path.is_empty() {
            continue;
        }
        row.path = breadcrumb(catalog, &row.uid, &row.status, &mut cache)?;
    }
    Ok(())
}

fn breadcrumb(
    catalog: &Catalog,
    uid: &str,
    status: &str,
    cache: &mut PathCache,
) -> Res<Vec<NodeRef>> {
    if status == "proposed" {
        if let Some(s) = catalog.suggestion_get(uid).map_err(db_err)? {
            return Ok(s
                .path
                .into_iter()
                .map(|n| NodeRef {
                    id: n.id,
                    kind: n.type_id,
                    name: n.name,
                })
                .collect());
        }
    }
    match catalog
        .item_get(uid)
        .map_err(db_err)?
        .and_then(|d| d.item.leaf_node)
    {
        Some(leaf) => cache.refs(catalog, leaf),
        None => Ok(Vec::new()),
    }
}

/// Add breadcrumb and clues to an inspector item.
pub fn enrich(catalog: &Catalog, item: &mut Item, names: &clues::Names) -> Res<()> {
    let uid = item.summary.uid.clone();
    if item.summary.status == "proposed" {
        if let Some(s) = catalog.suggestion_get(&uid).map_err(db_err)? {
            item.summary.path = s
                .path
                .iter()
                .map(|n| NodeRef {
                    id: n.id,
                    kind: n.type_id.clone(),
                    name: n.name.clone(),
                })
                .collect();
            item.signals = clues::from_reasons(
                &s.reasons,
                &s.fields,
                &crate::review::crumbs(&s.path),
                names,
            );
            return Ok(());
        }
    }
    let Some(d) = catalog.item_get(&uid).map_err(db_err)? else {
        return Ok(());
    };
    if item.summary.path.is_empty() {
        if let Some(leaf) = d.item.leaf_node {
            item.summary.path = PathCache::default().refs(catalog, leaf)?;
        }
    }
    if let Some(path) = main_file(&d) {
        item.signals = clues::from_path(path);
    }
    Ok(())
}
