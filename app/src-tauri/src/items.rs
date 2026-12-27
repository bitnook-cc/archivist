//! Item listing for the browser: maps the frontend's `ItemQuery` onto the core catalog
//! API and core `ItemDetail`s onto the frontend `Item` shape.
//!
//! Filtering, the smart lists, sorting and counts are the catalog's (SQL, keyset
//! pagination; S15). Per row, the page's items are looked up one by one for what the
//! summary row lacks (which reader opens it, file types).

use crate::dto::{FileEntry, Item, ItemPage, ItemQuery, ItemSummary, ItemTag, LibraryStats};
use archivist_core::{
    catalog::{query::MAX_PAGE, ItemDetail, ItemSummary as CoreSummary},
    video::Shelf,
    Catalog, ItemCursor, ItemFilter, SortKey,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
    /// Keyset position (the core's cursor) and the list's total.
    Key { key: SortKey, id: i64, total: u64 },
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
        reading: keys.reading,
        text: query
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        status: list_status(query.list.as_deref().unwrap_or("all")).map(str::to_owned),
        place: query.place.clone(),
        hide_types: query.hide_types.clone(),
        folder: query.folder.clone(),
        show: query.show.clone(),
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

/// Number of items matching `filter` (one SQL count, S15).
pub fn count(catalog: &Catalog, filter: &ItemFilter) -> Res<u64> {
    catalog.items_count(filter).map_err(db_err)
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

pub fn to_summary(d: &ItemDetail, shelf: Option<Shelf>) -> ItemSummary {
    use archivist_core::catalog::shows;
    ItemSummary {
        id: d.item.id,
        uid: d.item.uid.clone(),
        title: archivist_core::catalog::display_title(&d.item.title, &d.fields).into_owned(),
        status: d.item.status.clone(),
        // TODO(M2): breadcrumb from the ontology (leaf node and its ancestors; for
        // proposed items, the suggested node).
        path: Vec::new(),
        fields: string_fields(&d.fields),
        facts: shows::facts(d, shelf),
        folder: shows::main_path(d)
            .and_then(|p| p.rsplit_once('/'))
            .map(|(dir, _)| dir.to_owned())
            .unwrap_or_default(),
        added: archivist_core::iso_utc(d.item.added),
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

pub fn to_item(d: &ItemDetail, shelf: Option<Shelf>) -> Item {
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
        summary: to_summary(d, shelf),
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
        matched: false,
        part_of: d.part_of.clone(),
        parts: d.parts.clone(),
        cloud: Default::default(),
        cover: None,
    }
}

pub fn item_get(catalog: &Catalog, uid: &str) -> Res<Item> {
    let shelf = catalog.shelf().map_err(db_err)?;
    detail(catalog, uid).map(|d| to_item(&d, shelf))
}

/// Items read most recently in the Recent list (and File › Open Recent Document).
pub const RECENT_ITEMS: usize = 100;

/// The Recent list: the items read most recently, newest first, in one page; a title
/// search narrows it.
fn recent(catalog: &Catalog, query: &ItemQuery) -> Res<ItemPage> {
    let words: Vec<String> = query
        .search
        .as_deref()
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    let shelf = catalog.shelf().map_err(db_err)?;
    let items = catalog
        .recent_items(RECENT_ITEMS)
        .map_err(db_err)?
        .into_iter()
        .filter(|row| {
            let title = row.title.to_lowercase();
            words.iter().all(|w| title.contains(w.as_str()))
        })
        .map(|row| {
            let path = crumbs(&row.path);
            let mut summary = to_summary(&catalog.item_detail(row).map_err(db_err)?, shelf);
            summary.path = path;
            Ok(summary)
        })
        .collect::<Res<Vec<_>>>()?;
    Ok(ItemPage {
        total: items.len() as u64,
        items,
        next_cursor: None,
    })
}

/// One page of the browser's list. Filtering (search, tags, smart lists), sorting and
/// counting all happen in the catalog's SQL with keyset pagination; only the rows of
/// this page are looked at one by one (S15).
pub fn items_query(catalog: &Catalog, query: &ItemQuery) -> Res<ItemPage> {
    if query.list.as_deref() == Some("recent") {
        return recent(catalog, query);
    }
    if let (Some(show), None) = (query.show.as_deref(), query.sort.as_deref()) {
        return episodes(catalog, query, show);
    }
    let limit = query.limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE);
    let filter = list_filter(query)?;
    let stale = || "This list is out of date. Please refresh.".to_owned();
    let (after, total) = match query.cursor.as_deref() {
        None | Some("") => (None, count(catalog, &filter)?),
        Some(text) => match Cursor::decode(text).ok_or_else(stale)? {
            Cursor::Key { key, id, total } => (Some(ItemCursor { key, id }), total),
        },
    };
    let page = catalog
        .items_query(&filter, after.as_ref(), limit)
        .map_err(|e| match e {
            archivist_core::Error::Conflict(_) => stale(),
            e => db_err(e),
        })?;
    let shelf = catalog.shelf().map_err(db_err)?;
    // The rows are at hand: only their files are looked up (no second pass over the
    // whole catalog per row), and their breadcrumbs come with them.
    let items = page
        .items
        .into_iter()
        .map(|row| {
            let path = crumbs(&row.path);
            let mut summary = to_summary(&catalog.item_detail(row).map_err(db_err)?, shelf);
            summary.path = path;
            Ok(summary)
        })
        .collect::<Res<Vec<_>>>()?;
    let next_cursor = page.next.map(|c| {
        Cursor::Key {
            key: c.key,
            id: c.id,
            total,
        }
        .encode()
    });
    Ok(ItemPage {
        items,
        total,
        next_cursor,
    })
}

/// The episodes of a show in order, season by season, in one page.
fn episodes(catalog: &Catalog, query: &ItemQuery, show: &str) -> Res<ItemPage> {
    let shelf = catalog.shelf().map_err(db_err)?;
    let order: std::collections::HashMap<String, usize> = catalog
        .show_episodes(show, None)
        .map_err(db_err)?
        .into_iter()
        .enumerate()
        .map(|(i, uid)| (uid, i))
        .collect();
    let mut rows = collect_all(catalog, &list_filter(query)?)?;
    rows.sort_by_key(|r| order.get(&r.uid).copied().unwrap_or(usize::MAX));
    if query.reverse {
        rows.reverse();
    }
    let items = rows
        .into_iter()
        .map(|row| {
            let path = crumbs(&row.path);
            let mut summary = to_summary(&catalog.item_detail(row).map_err(db_err)?, shelf);
            summary.path = path;
            Ok(summary)
        })
        .collect::<Res<Vec<_>>>()?;
    Ok(ItemPage {
        total: items.len() as u64,
        items,
        next_cursor: None,
    })
}

/// A core breadcrumb as the webview gets it.
fn crumbs(path: &[archivist_core::ontology::PathNode]) -> Vec<crate::dto::NodeRef> {
    path.iter()
        .map(|n| crate::dto::NodeRef {
            id: n.id,
            kind: n.type_id.clone(),
            name: n.name.clone(),
        })
        .collect()
}

/// The catalog filter for a query: its smart list and sort order included.
fn list_filter(query: &ItemQuery) -> Res<ItemFilter> {
    use archivist_core::catalog::query::{ItemList, ItemSort};
    let list = match query.list.as_deref().unwrap_or("all") {
        "duplicates" => ItemList::Duplicates,
        "matched" => ItemList::Matched,
        "missing" => ItemList::Missing,
        _ => ItemList::All,
    };
    let sort = match query.sort.as_deref().unwrap_or("title") {
        "added" => ItemSort::Added,
        "size" => ItemSort::Size,
        "year" => ItemSort::Year,
        "aired" => ItemSort::Aired,
        "title" => ItemSort::Title,
        other => return Err(format!("“{other}” isn't a way to sort the list.")),
    };
    Ok(ItemFilter {
        list,
        sort,
        reverse: query.reverse,
        ..base_filter(query)
    })
}

/// The sidebar counts: each one SQL count (S15).
pub fn stats(catalog: &Catalog) -> Res<LibraryStats> {
    use archivist_core::catalog::query::ItemList;
    let core = catalog.stats().map_err(db_err)?;
    let of = |list: ItemList, status: Option<&str>| {
        count(
            catalog,
            &ItemFilter {
                list,
                status: status.map(str::to_owned),
                ..ItemFilter::default()
            },
        )
    };
    Ok(LibraryStats {
        all: core.items,
        review: of(ItemList::All, Some("proposed"))?,
        unsorted: core.items_inbox,
        duplicates: of(ItemList::Duplicates, None)?,
        matched: of(ItemList::Matched, None)?,
        missing: of(ItemList::Missing, None)?,
        searchable: count(
            catalog,
            &ItemFilter {
                formats: vec!["PDF".into(), "EPUB".into()],
                ..ItemFilter::default()
            },
        )?,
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
            key: SortKey::Text("Sága \"v1\"".into()),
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
