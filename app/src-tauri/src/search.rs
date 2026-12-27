//! Search inside books (indexing design §2.2, §6): the "Inside books" scope of the
//! library's search box.
//!
//! The library and its index are opened read-only for each search ([`ReadOnlyLibrary`],
//! [`index::open_for_search`]) and searched **outside the state lock**: only the root
//! is read under it, so a long search never holds up the rest of the app (and the
//! scan or Organize writing meanwhile is no obstacle). Filters are the library
//! browser's (place, tags incl. file type, smart list) plus a reading status; "more in
//! this book" is the same query with one item.

use crate::{
    dto::{
        ContentAt, InsideBook, InsideCitation, InsideCorrection, InsideIndexing, InsidePage,
        InsideQuery, InsideResults, ItemQuery,
    },
    items,
    state::AppState,
};
use archivist_core::{
    catalog::{query::ItemList, reading},
    index::{self, BookHit, PageHit, SearchOptions},
    ContentFilter, ReadOnlyLibrary,
};

/// Books returned at most, and pages per book at most ("more in this book" asks for
/// many of one book, for moving between them in the reader).
pub const MAX_BOOKS: usize = 200;
pub const MAX_PAGES_PER_BOOK: usize = 500;

/// Search inside the books of the library on screen (`session`).
pub fn search_inside(
    state: &AppState,
    session: Option<u64>,
    query: InsideQuery,
) -> Result<InsideResults, String> {
    let root = state.with_session(session, |open| Ok(open.root.clone()))?;
    // Everything below runs without the state lock.
    let library = ReadOnlyLibrary::open(&root).map_err(items::db_err)?;
    if !index::switch(library.id(), library.root()).enabled {
        return Ok(InsideResults::Off);
    }
    if let Some(r) = query.reading.as_deref() {
        if !reading::STATUSES.contains(&r) {
            return Err("That isn't a reading status.".into());
        }
    }
    let status = index::status(&library).map_err(items::db_err)?;
    // Files with no text (encrypted, damaged) count as done: they are not waited for.
    let settled = status.indexed + status.outcomes.values().sum::<u64>();
    let indexing = (!status.exists || settled < status.eligible).then_some(InsideIndexing {
        indexed: status.indexed,
        eligible: status.eligible,
    });
    let text = query.text.trim();
    let reader = match index::open_for_search(&library) {
        Ok(reader) => reader,
        // Turned on, nothing written yet: the first files are still being read.
        Err(archivist_core::Error::NoIndex) => {
            return Ok(InsideResults::Results {
                query: text.to_owned(),
                books: Vec::new(),
                more_books: false,
                corrections: Vec::new(),
                searched: 0,
                indexing,
            })
        }
        Err(e) => return Err(index_err(e)),
    };
    let options = SearchOptions {
        filter: content_filter(&query),
        books: query.books.unwrap_or(50).clamp(1, MAX_BOOKS),
        pages_per_book: query
            .pages_per_book
            .unwrap_or(3)
            .clamp(1, MAX_PAGES_PER_BOOK),
    };
    let found = index::search(&library, &reader, text, &options).map_err(index_err)?;
    Ok(InsideResults::Results {
        query: found.query,
        books: found.books.into_iter().map(book).collect(),
        more_books: found.more_books,
        corrections: found
            .corrections
            .into_iter()
            .map(|c| InsideCorrection {
                from: c.from,
                to: c.to,
            })
            .collect(),
        searched: found.searched,
        indexing,
    })
}

fn index_err(e: archivist_core::Error) -> String {
    format!("The search index could not be read ({e}).")
}

/// The catalog filter of a search: the browser's view and tag filters, never its title
/// search, plus a reading status and an item.
fn content_filter(query: &InsideQuery) -> ContentFilter {
    let view = ItemQuery {
        list: query.list.clone(),
        place: query.place.clone(),
        search: None,
        tags: query.tags.clone(),
        hide_types: Vec::new(),
        folder: query.folder.clone(),
        ..ItemQuery::default()
    };
    let mut items = items::base_filter(&view);
    items.list = match query.list.as_deref() {
        Some("duplicates") => ItemList::Duplicates,
        Some("matched") => ItemList::Matched,
        Some("missing") => ItemList::Missing,
        _ => ItemList::All,
    };
    ContentFilter {
        items,
        reading: query.reading.clone(),
        item_uids: query.item_uid.iter().cloned().collect(),
    }
}

fn book(b: BookHit) -> InsideBook {
    let pages: Vec<InsidePage> = b.pages.into_iter().map(page).collect();
    InsideBook {
        online_only: !pages.is_empty() && pages.iter().all(|p| p.online_only),
        item_uid: b.item_uid,
        title: b.title,
        place: b.place,
        matched_pages: b.matched_pages,
        more_pages: b.more_pages,
        pages,
    }
}

/// Where the reader opens a hit: the physical page (PDF), or for an EPUB section its
/// spine index and the character offset where the section starts in that spine
/// document's text (the reader then marks the first match at or after it).
fn at_of(hit: &PageHit) -> ContentAt {
    let at = hit.citation.at;
    ContentAt {
        page: at.page.map(u64::from),
        spine: at.spine.map(u64::from),
        offset: at.offset.map(u64::from),
    }
}

fn page(p: PageHit) -> InsidePage {
    let at = at_of(&p);
    let file_type =
        archivist_core::format::format_label(&p.media_type, p.path.as_deref().unwrap_or(""));
    InsidePage {
        citation: InsideCitation {
            hash: p.citation.hash.to_string(),
            page: p.citation.at.page,

            label: p.citation.label,
            cite: p.citation.cite,
        },
        at,
        heading: p.heading,
        snippet: p.snippet,
        highlights: p.highlights,
        matches: p.matches,
        path: p.path,
        file_type,
        online_only: p.online_only,
        copies: p.copies,
    }
}
