//! Tags grouped by facet (design §4.2): the Details panel's tags, "Browse by" counts,
//! Settings › Tags and the look-ups' "Remove all tags from …". The UI says "tags"
//! and shows each group's label; "facet" is only the internal word.
//!
//! Filter keys on the wire: `t:<tag id>` for a tag, `d:<decade>` for a decade,
//! `f:<file type>` for a file type (`f:PDF`), `s:<status>` for a reading status
//! (`s:read`).

use crate::{
    dto::{Facet, FacetCounts, FacetValue, ItemQuery, ItemTag, TagValue},
    items::{base_filter, db_err},
};
use archivist_core::{BulkTagReport, Catalog, Error, FolderTag, ItemList, Library};

type Res<T> = Result<T, String>;

/// Values per group in "Browse by" unless the UI asks for another number.
const DEFAULT_VALUES: usize = 8;
/// Most values one call returns.
const MAX_VALUES: usize = 500;

/// Tag filters of a query, by kind.
#[derive(Debug, Default, PartialEq)]
pub struct FilterKeys {
    pub tags: Vec<i64>,
    pub decades: Vec<i64>,
    pub formats: Vec<String>,
    pub reading: Vec<String>,
}

/// `t:12` / `d:1990` / `f:PDF` keys → tag ids, decades and file types; unknown keys
/// are ignored.
pub fn filter_keys(keys: &[String]) -> FilterKeys {
    let mut out = FilterKeys::default();
    for key in keys {
        if let Some(id) = key.strip_prefix("t:").and_then(|v| v.parse().ok()) {
            if !out.tags.contains(&id) {
                out.tags.push(id);
            }
        } else if let Some(decade) = key.strip_prefix("d:").and_then(|v| v.parse::<i64>().ok()) {
            if !out.decades.contains(&decade) {
                out.decades.push(decade);
            }
        } else if let Some(format) = key.strip_prefix("f:").filter(|v| !v.is_empty()) {
            let format = format.to_ascii_uppercase();
            if !out.formats.contains(&format) {
                out.formats.push(format);
            }
        } else if let Some(status) = key.strip_prefix("s:") {
            if archivist_core::catalog::reading::STATUSES.contains(&status)
                && !out.reading.iter().any(|s| s == status)
            {
                out.reading.push(status.to_owned());
            }
        }
    }
    out
}

/// Plain words for tag errors.
pub fn tag_err(e: Error) -> String {
    match e {
        Error::ItemNotFound(_) => "This item no longer exists. Try refreshing the list.".into(),
        Error::NodeNotFound(_) => "That tag no longer exists.".into(),
        Error::InvalidOntology(msg) | Error::Conflict(msg) => {
            let mut chars = msg.chars();
            match chars.next() {
                Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
                None => "That didn't work.".into(),
            }
        }
        other => db_err(other),
    }
}

fn facet(f: archivist_core::FacetInfo) -> Facet {
    Facet {
        id: f.id,
        label: f.label,
        values: f.values,
        items: f.items,
        folder_level: f.folder_level,
        derived: f.derived,
    }
}

/// All tag groups, from the read connection (`tag_levels` from the config).
pub fn facets_at(catalog: &Catalog, tag_levels: &[String]) -> Res<Vec<Facet>> {
    Ok(catalog
        .facets(tag_levels)
        .map_err(db_err)?
        .into_iter()
        .map(facet)
        .collect())
}

pub fn facet_counts(
    catalog: &Catalog,
    query: &ItemQuery,
    facet: Option<&str>,
    limit: Option<usize>,
) -> Res<Vec<FacetCounts>> {
    let mut filter = base_filter(query);
    // Duplicates and Missing are filtered in the shell for the list; the core's lists
    // say the same for counting.
    filter.list = match query.list.as_deref() {
        Some("duplicates") => ItemList::Duplicates,
        Some("matched") => ItemList::Matched,
        Some("missing") => ItemList::Missing,
        _ => ItemList::All,
    };
    let limit = limit.unwrap_or(DEFAULT_VALUES).clamp(1, MAX_VALUES);
    Ok(catalog
        .facet_counts(&filter, facet, limit)
        .map_err(db_err)?
        .into_iter()
        .map(|c| FacetCounts {
            id: c.id,
            label: c.label,
            total: c.total,
            values: c
                .values
                .into_iter()
                .map(|v| FacetValue {
                    key: match (
                        v.node,
                        v.decade,
                        v.format.or(v.reading.map(|r| format!("s:{r}"))),
                    ) {
                        (Some(id), _, _) => format!("t:{id}"),
                        (None, Some(decade), _) => format!("d:{decade}"),
                        (None, None, Some(s)) if s.starts_with("s:") => s,
                        (None, None, Some(format)) => format!("f:{format}"),
                        (None, None, None) => String::new(),
                    },
                    name: v.name,
                    count: v.count,
                })
                .collect(),
        })
        .collect())
}

pub fn tag_values(
    catalog: &Catalog,
    facet: &str,
    search: Option<&str>,
    limit: Option<usize>,
) -> Res<Vec<TagValue>> {
    Ok(catalog
        .tag_values(facet, search, limit.unwrap_or(20).clamp(1, MAX_VALUES))
        .map_err(db_err)?
        .into_iter()
        .map(|v| TagValue {
            id: v.id,
            name: v.name,
            count: v.count,
        })
        .collect())
}

pub fn item_tag_add(library: &mut Library, uid: &str, facet: &str, name: &str) -> Res<ItemTag> {
    if name.trim().is_empty() {
        return Err("Type a name for the tag.".into());
    }
    let tag = library.item_tag_add(uid, facet, name).map_err(tag_err)?;
    Ok(ItemTag {
        id: tag.id,
        facet: tag.facet,
        name: tag.name,
        source: tag.source,
    })
}

/// The tag spellings the library knows (its preset's, and its types), as
/// [`Library::seed`] gives them, without the write connection.
pub fn seed_of(
    config: &archivist_core::LibraryConfig,
) -> std::collections::BTreeMap<String, Vec<archivist_core::SeedNode>> {
    let mut seed = archivist_core::Preset::get(&config.kind)
        .map(|p| p.seed)
        .unwrap_or_default();
    archivist_core::tags::seed_types(&mut seed, &config.types.list);
    seed
}

/// What tagging a selection did: the tag, and how many items got it.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ItemsTagged {
    pub tag: ItemTag,
    pub report: BulkTagReport,
}

pub fn items_tag_add(
    library: &mut Library,
    uids: &[String],
    facet: &str,
    name: &str,
) -> Res<ItemsTagged> {
    if name.trim().is_empty() {
        return Err("Type a name for the tag.".into());
    }
    if uids.is_empty() {
        return Err("Select the items to tag first.".into());
    }
    let (tag, report) = library.items_tag_add(uids, facet, name).map_err(tag_err)?;
    Ok(ItemsTagged {
        tag: ItemTag {
            id: tag.id,
            facet: tag.facet,
            name: tag.name,
            source: tag.source,
        },
        report,
    })
}

pub fn folders_tag(
    library: &mut Library,
    facet: &str,
    folders: &[FolderTag],
    keep: bool,
) -> Res<BulkTagReport> {
    if let Some(f) = folders.iter().find(|f| f.value.trim().is_empty()) {
        return Err(format!("Type a tag for the folder {}.", f.folder));
    }
    library.folders_tag(facet, folders, keep).map_err(tag_err)
}

pub fn facet_add(library: &mut Library, label: &str) -> Res<Facet> {
    library
        .catalog_mut()
        .facet_add(label)
        .map(facet)
        .map_err(tag_err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_parse() {
        let keys: Vec<String> = [
            "t:12", "d:1990", "t:12", "x:1", "t:abc", "d:2000", "f:pdf", "f:PDF", "f:", "s:read",
            "s:seen",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        assert_eq!(
            filter_keys(&keys),
            FilterKeys {
                tags: vec![12],
                decades: vec![1990, 2000],
                reading: vec!["read".into()],
                formats: vec!["PDF".into()],
            }
        );
    }
}
