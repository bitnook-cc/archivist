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
    dto::{Item, NodeRef},
    items::db_err,
};
use archivist_core::{catalog::ItemDetail, Catalog};

type Res<T> = Result<T, String>;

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

/// Add breadcrumb and clues to an inspector item.
pub fn enrich(catalog: &Catalog, item: &mut Item, names: &clues::Names) -> Res<()> {
    let uid = item.summary.uid.clone();
    item.matched = catalog.item_matched(&uid).map_err(db_err)?;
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
    if item.summary.path.is_empty() && d.item.placed {
        item.summary.path = d
            .item
            .path
            .iter()
            .map(|n| NodeRef {
                id: n.id,
                kind: n.type_id.clone(),
                name: n.name.clone(),
            })
            .collect();
    }
    if let Some(path) = main_file(&d) {
        item.signals = clues::from_path(path);
    }
    Ok(())
}
