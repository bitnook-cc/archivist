//! Item listing for the browser: maps the frontend's `ItemQuery` onto the core catalog
//! API and core `ItemDetail`s onto the frontend `Item` shape.
//!
//! The M1 core only lists items by title with a keyset cursor and has no count or
//! aggregate columns, so some work happens here:
//! - `total` is counted by paging through the filter (only on the first page; later
//!   pages carry it inside the cursor);
//! - per-row file count, size, duplicate and missing flags come from `item_get`;
//! - the `duplicates` / `missing` lists and the `added` / `size` sorts load the whole
//!   filtered list and paginate by offset.
//!
//! TODO(core): an `items_query` that returns aggregates, counts, and supports these
//! lists/sorts in SQL would make all of this a single query.

use crate::dto::{FileEntry, Item, ItemPage, ItemQuery, ItemSummary, ItemTag, LibraryStats};
use archivist_core::{
    catalog::{query::MAX_PAGE, ItemDetail, ItemSummary as CoreSummary},
    Catalog, ItemCursor, ItemFilter, SortKey,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

type Res<T> = Result<T, String>;

/// Default page size when the frontend does not send one.
const DEFAULT_PAGE: usize = 400;

pub fn db_err(e: archivist_core::Error) -> String {
    format!("The library catalog could not be read ({e}).")
}

/// Opaque pagination state, hex-encoded JSON on the wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "lowercase")]
enum Cursor {
    /// Keyset position in title order (core cursor).
    Key { title: String, id: i64, total: u64 },
    /// Offset into a list sorted or filtered in the shell.
    Offset { offset: usize, total: u64 },
}

impl Cursor {
    fn encode(&self) -> String {
        let json = serde_json::to_vec(self).expect("cursor serializes");
        json.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn decode(text: &str) -> Option<Cursor> {
        if !text.len().is_multiple_of(2) || !text.is_ascii() {
            return None;
        }
        let bytes = (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
            .collect::<Option<Vec<u8>>>()?;
        serde_json::from_slice(&bytes).ok()
    }
}

/// Status filter for a smart list, or `None` for lists that are filtered in the shell.
fn list_status(list: &str) -> Option<&'static str> {
    match list {
        "review" => Some("proposed"),
        "unsorted" => Some("inbox"),
        _ => None,
    }
}

pub fn base_filter(query: &ItemQuery) -> ItemFilter {
    let keys = crate::tags::filter_keys(&query.tags);
    ItemFilter {
        tags: keys.tags,
        decades: keys.decades,
        formats: keys.formats,
        text: query
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        status: list_status(query.list.as_deref().unwrap_or("all")).map(str::to_owned),
        node: query.node_id,
        ..ItemFilter::default()
    }
}

/// Every item matching `filter`, in title order.
pub fn collect_all(catalog: &Catalog, filter: &ItemFilter) -> Res<Vec<CoreSummary>> {
    let mut out = Vec::new();
    let mut after: Option<ItemCursor> = None;
    loop {
        let page = catalog
            .items_query(filter, after.as_ref(), MAX_PAGE)
            .map_err(db_err)?;
        out.extend(page.items);
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(out),
        }
    }
}

/// Number of items matching `filter`.
pub fn count(catalog: &Catalog, filter: &ItemFilter) -> Res<u64> {
    let mut n = 0u64;
    let mut after: Option<ItemCursor> = None;
    loop {
        let page = catalog
            .items_query(filter, after.as_ref(), MAX_PAGE)
            .map_err(db_err)?;
        n += page.items.len() as u64;
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(n),
        }
    }
}

fn detail(catalog: &Catalog, uid: &str) -> Res<ItemDetail> {
    catalog
        .item_get(uid)
        .map_err(db_err)?
        .ok_or_else(|| "This item no longer exists. Try refreshing the list.".to_owned())
}

fn is_live(state: &str) -> bool {
    state == "present" || state == "pending"
}

/// Content that vanished: some blob had a path that is now missing and has no other
/// present (or cloud-pending) copy. Blobs superseded by an edit have no locations at all
/// and do not count.
fn is_missing(d: &ItemDetail) -> bool {
    d.blobs.iter().any(|b| {
        b.locations.iter().any(|l| l.state == "missing")
            && !b.locations.iter().any(|l| is_live(&l.state))
    }) || (d.placeholders.iter().any(|l| l.state == "missing")
        && !d.placeholders.iter().any(|l| is_live(&l.state)))
}

/// Some content is present at more than one path.
fn is_duplicate(d: &ItemDetail) -> bool {
    d.blobs
        .iter()
        .any(|b| b.locations.iter().filter(|l| l.state == "present").count() > 1)
}

/// Bytes of the item's current content (blobs that still have a location).
fn total_size(d: &ItemDetail) -> u64 {
    d.blobs
        .iter()
        .filter(|b| !b.locations.is_empty())
        .map(|b| b.size)
        .sum::<u64>()
        + d.placeholders.iter().map(|l| l.size).sum::<u64>()
}

/// JSON fields → string map (numbers and bools stringified, nested values dropped).
fn string_fields(fields: &serde_json::Value) -> BTreeMap<String, String> {
    let Some(map) = fields.as_object() else {
        return BTreeMap::new();
    };
    map.iter()
        .filter_map(|(k, v)| {
            let s = match v {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Bool(b) => b.to_string(),
                _ => return None,
            };
            Some((k.clone(), s))
        })
        .collect()
}

pub fn to_summary(d: &ItemDetail) -> ItemSummary {
    ItemSummary {
        id: d.item.id,
        uid: d.item.uid.clone(),
        title: d.item.title.clone(),
        status: d.item.status.clone(),
        // TODO(M2): breadcrumb from the ontology (leaf node and its ancestors; for
        // proposed items, the suggested node).
        path: Vec::new(),
        fields: string_fields(&d.fields),
        // Filled in by `thumbs::fill`.
        thumb: None,
        thumb_large: None,
        file_count: (d.blobs.iter().filter(|b| !b.locations.is_empty()).count()
            + d.placeholders.len()) as u64,
        size: total_size(d),
        duplicate: is_duplicate(d),
        missing: is_missing(d),
        online_only: d.item.online_only,
        reading: d.item.reading.clone(),
        // Filled in by `reader::fill_progress`.
        progress: None,
        read_kind: crate::reader::read_kind(d),
        formats: archivist_core::format::item_formats(d),
    }
}

pub fn to_item(d: &ItemDetail) -> Item {
    let files = d
        .blobs
        .iter()
        .flat_map(|b| {
            b.locations.iter().map(move |l| {
                let format = archivist_core::format::format_of(&b.media_type, &l.path);
                FileEntry {
                    hash: b.hash.to_string(),
                    path: l.path.clone(),
                    size: l.size,
                    role: b.role.clone(),
                    preferred: b.preferred,
                    media_type: b.media_type.clone(),
                    state: l.state.clone(),
                    format: format.as_ref().map(|f| f.format.clone()),
                    named_as: format.and_then(|f| f.named_as),
                }
            })
        })
        // Online-only files never read: no content (hash) yet.
        .chain(d.placeholders.iter().map(|l| FileEntry {
            hash: String::new(),
            path: l.path.clone(),
            size: l.size,
            role: "main".into(),
            preferred: false,
            media_type: String::new(),
            state: l.state.clone(),
            format: archivist_core::format::format_label("", &l.path),
            named_as: None,
        }))
        .collect();
    // Details: the item's own fields over the suggested ones.
    let mut details = d
        .suggestion
        .as_ref()
        .map(|s| string_fields(&s.fields))
        .unwrap_or_default();
    details.extend(string_fields(&d.fields));
    Item {
        summary: to_summary(d),
        files,
        // Filled in by `detail::enrich`.
        signals: Vec::new(),
        tags: d
            .tags
            .iter()
            .map(|t| ItemTag {
                id: t.id,
                facet: t.facet.clone(),
                name: t.name.clone(),
                source: t.source.clone(),
            })
            .collect(),
        details,
        cloud: Default::default(),
    }
}

pub fn item_get(catalog: &Catalog, uid: &str) -> Res<Item> {
    detail(catalog, uid).map(|d| to_item(&d))
}

pub fn items_query(catalog: &Catalog, query: &ItemQuery) -> Res<ItemPage> {
    let limit = query.limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE);
    let list = query.list.as_deref().unwrap_or("all");
    let sort = query.sort.as_deref().unwrap_or("title");
    let cursor = match query.cursor.as_deref() {
        None | Some("") => None,
        Some(text) => {
            Some(Cursor::decode(text).ok_or("This list is out of date. Please refresh.")?)
        }
    };
    let filter = base_filter(query);
    let shell_filtered = matches!(list, "duplicates" | "missing");

    if !shell_filtered && sort == "title" {
        // Fast path: core keyset pagination.
        let (after, total) = match cursor {
            Some(Cursor::Key { title, id, total }) => (
                Some(ItemCursor {
                    key: SortKey::Text(title),
                    id,
                }),
                total,
            ),
            None => (None, count(catalog, &filter)?),
            Some(Cursor::Offset { .. }) => {
                return Err("This list is out of date. Please refresh.".into())
            }
        };
        let page = catalog
            .items_query(&filter, after.as_ref(), limit)
            .map_err(db_err)?;
        let items = page
            .items
            .iter()
            .map(|s| detail(catalog, &s.uid).map(|d| to_summary(&d)))
            .collect::<Res<Vec<_>>>()?;
        let next_cursor = page.next.map(|c| {
            Cursor::Key {
                title: match c.key {
                    SortKey::Text(key) => key,
                    SortKey::Int(n) => n.to_string(),
                },
                id: c.id,
                total,
            }
            .encode()
        });
        return Ok(ItemPage {
            items,
            total,
            next_cursor,
        });
    }

    // Slow path: whole filtered list, then filter/sort/offset here.
    let offset = match cursor {
        Some(Cursor::Offset { offset, .. }) => offset,
        None => 0,
        Some(Cursor::Key { .. }) => return Err("This list is out of date. Please refresh.".into()),
    };
    let mut rows = collect_all(catalog, &filter)?;
    let mut details: HashMap<String, ItemDetail> = HashMap::new();
    let load = |uid: &str, details: &mut HashMap<String, ItemDetail>| -> Res<()> {
        if !details.contains_key(uid) {
            details.insert(uid.to_owned(), detail(catalog, uid)?);
        }
        Ok(())
    };
    match list {
        "duplicates" => {
            let uids = duplicate_uids(catalog)?;
            rows.retain(|r| uids.contains(&r.uid));
        }
        "missing" => {
            if has_missing_locations(catalog)? {
                for r in &rows {
                    load(&r.uid, &mut details)?;
                }
                rows.retain(|r| is_missing(&details[&r.uid]));
            } else {
                rows.clear();
            }
        }
        _ => {}
    }
    match sort {
        // Item ids grow with insertion order: newest first.
        "added" => rows.sort_by_key(|r| std::cmp::Reverse(r.id)),
        "size" => {
            for r in &rows {
                load(&r.uid, &mut details)?;
            }
            // Stable sort keeps title order for equal sizes.
            rows.sort_by_key(|r| std::cmp::Reverse(total_size(&details[&r.uid])));
        }
        _ => {}
    }
    let total = rows.len() as u64;
    let end = offset.saturating_add(limit).min(rows.len());
    let page = rows.get(offset.min(rows.len())..end).unwrap_or_default();
    let mut items = Vec::with_capacity(page.len());
    for r in page {
        load(&r.uid, &mut details)?;
        items.push(to_summary(&details[&r.uid]));
    }
    let next_cursor = (end < rows.len()).then(|| Cursor::Offset { offset: end, total }.encode());
    Ok(ItemPage {
        items,
        total,
        next_cursor,
    })
}

fn duplicate_uids(catalog: &Catalog) -> Res<HashSet<String>> {
    Ok(catalog
        .duplicates()
        .map_err(db_err)?
        .into_iter()
        .filter_map(|g| g.item_uid)
        .collect())
}

fn has_missing_locations(catalog: &Catalog) -> Res<bool> {
    Ok(catalog.stats().map_err(db_err)?.locations_missing > 0)
}

pub fn stats(catalog: &Catalog) -> Res<LibraryStats> {
    let core = catalog.stats().map_err(db_err)?;
    let review = count(
        catalog,
        &ItemFilter {
            status: Some("proposed".into()),
            ..ItemFilter::default()
        },
    )?;
    let missing = if core.locations_missing > 0 {
        let mut n = 0;
        for r in collect_all(catalog, &ItemFilter::default())? {
            if is_missing(&detail(catalog, &r.uid)?) {
                n += 1;
            }
        }
        n
    } else {
        0
    };
    Ok(LibraryStats {
        all: core.items,
        review,
        unsorted: core.items_inbox,
        duplicates: duplicate_uids(catalog)?.len() as u64,
        missing,
        // Filled in by the caller from a filing plan (`organize::to_organize`).
        to_organize: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use archivist_core::{Library, NoProgress};
    use std::{fs, sync::atomic::AtomicBool};

    fn library() -> (tempfile::TempDir, Library) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("Image/Saga")).unwrap();
        fs::create_dir_all(root.join("Downloads")).unwrap();
        for i in 1..=5 {
            fs::write(
                root.join(format!("Image/Saga/Saga v0{i}.cbz")),
                vec![i as u8; 100 * i],
            )
            .unwrap();
        }
        fs::write(root.join("Downloads/copy of v01.cbz"), vec![1u8; 100]).unwrap();
        fs::write(root.join("Downloads/Manual.pdf"), b"%PDF-1.4 fake").unwrap();
        let mut lib = Library::create(root, "Test", "comics").unwrap();
        lib.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
        (dir, lib)
    }

    #[test]
    fn cursor_round_trips() {
        archivist_core::home::isolate_for_tests();
        let c = Cursor::Key {
            title: "Sága \"v1\"".into(),
            id: 7,
            total: 9,
        };
        assert_eq!(Cursor::decode(&c.encode()), Some(c));
        assert_eq!(Cursor::decode("zz"), None);
    }

    #[test]
    fn pages_through_all_items_with_total() {
        archivist_core::home::isolate_for_tests();
        let (_dir, lib) = library();
        let cat = lib.catalog();
        let mut q = ItemQuery {
            limit: Some(2),
            ..ItemQuery::default()
        };
        let mut seen = Vec::new();
        loop {
            let page = items_query(cat, &q).unwrap();
            assert_eq!(page.total, 6);
            seen.extend(page.items.into_iter().map(|i| i.title));
            match page.next_cursor {
                Some(c) => q.cursor = Some(c),
                None => break,
            }
        }
        assert_eq!(seen.len(), 6);
    }

    #[test]
    fn search_lists_and_sorts() {
        archivist_core::home::isolate_for_tests();
        let (_dir, lib) = library();
        let cat = lib.catalog();
        let q = |list: &str, search: Option<&str>, sort: &str| ItemQuery {
            list: Some(list.into()),
            search: search.map(str::to_owned),
            sort: Some(sort.into()),
            ..ItemQuery::default()
        };
        let page = items_query(cat, &q("all", Some("manual"), "title")).unwrap();
        assert_eq!(page.total, 1);

        let dups = items_query(cat, &q("duplicates", None, "title")).unwrap();
        assert_eq!(dups.total, 1);
        assert!(dups.items[0].duplicate);

        let by_size = items_query(cat, &q("all", None, "size")).unwrap();
        assert_eq!(by_size.items[0].size, 500);

        let stats = stats(cat).unwrap();
        assert_eq!((stats.all, stats.unsorted, stats.duplicates), (6, 6, 1));

        let item = item_get(cat, &dups.items[0].uid).unwrap();
        assert_eq!(item.files.len(), 2);
        assert!(item.files[0].hash.starts_with("b3:"));
    }

    #[test]
    fn rows_and_files_carry_their_file_type() {
        archivist_core::home::isolate_for_tests();
        let (dir, mut lib) = library();
        // A ZIP named .cbr: shown as the CBZ it is, with the name it has.
        fs::write(
            dir.path().join("Downloads/Misnamed.cbr"),
            b"PK\x03\x04\x14\x00\x00\x00\x08\x00rest",
        )
        .unwrap();
        // The same volume as a CBZ and a PDF: one item, both types, the main file first.
        fs::write(dir.path().join("Image/Saga/Saga v06.cbz"), vec![6u8; 600]).unwrap();
        fs::write(dir.path().join("Image/Saga/Saga v06.pdf"), b"%PDF-1.4 six").unwrap();
        lib.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
        lib.analyze(
            &|_: archivist_core::AnalysisProgress| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        let cat = lib.catalog();
        let all = items_query(cat, &ItemQuery::default()).unwrap();
        let row = |title: &str| all.items.iter().find(|i| i.title.contains(title)).unwrap();
        let fmt = |title: &str| {
            row(title)
                .formats
                .iter()
                .map(|f| (f.format.clone(), f.named_as.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(fmt("Manual"), [("PDF".to_owned(), None)]);
        assert_eq!(fmt("Saga v02"), [("CBZ".to_owned(), None)]);
        assert_eq!(
            fmt("Misnamed"),
            [("CBZ".to_owned(), Some("cbr".to_owned()))]
        );
        assert_eq!(
            fmt("Saga v06"),
            [("CBZ".to_owned(), None), ("PDF".to_owned(), None)]
        );
        let json = serde_json::to_value(row("Misnamed")).unwrap();
        assert_eq!(json["formats"][0]["namedAs"], "cbr");

        let item = item_get(cat, &row("Misnamed").uid).unwrap();
        assert_eq!(item.files[0].format.as_deref(), Some("CBZ"));
        assert_eq!(item.files[0].named_as.as_deref(), Some("cbr"));

        // "Browse by" › File type, and filtering by it.
        let counts = crate::tags::facet_counts(cat, &ItemQuery::default(), None, None).unwrap();
        let types = counts.iter().find(|c| c.id == "filetype").unwrap();
        assert_eq!(types.label, "File type");
        let keys: Vec<(&str, u64)> = types
            .values
            .iter()
            .map(|v| (v.key.as_str(), v.count))
            .collect();
        assert_eq!(keys, [("f:CBZ", 7), ("f:PDF", 2)]);
        let pdfs = items_query(
            cat,
            &ItemQuery {
                tags: vec!["f:PDF".into()],
                ..ItemQuery::default()
            },
        )
        .unwrap();
        assert_eq!(pdfs.total, 2);
        assert!(pdfs.items.iter().any(|i| i.title == row("Manual").title));
        // The slow path (sorted by size) filters the same way.
        let pdfs = items_query(
            cat,
            &ItemQuery {
                tags: vec!["f:pdf".into()],
                sort: Some("size".into()),
                ..ItemQuery::default()
            },
        )
        .unwrap();
        assert_eq!(pdfs.total, 2);
    }
}
