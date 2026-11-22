//! Searching inside books (`docs/indexing.md` §6.1–6.3), on the read-only library handle
//! and a read-only index: works while the app (or `archivist index`) writes either.
//!
//! 1. **Catalog**: the filters (place incl. descendants, tags, file type, status,
//!    reading status, items) are resolved to the set of content hashes to search,
//!    each with its item; only live hashes (a present or online-only location) count.
//!    Nothing about the catalog is stored in the index, so renames, re-tags and
//!    hierarchy changes show up at once.
//! 2. **Index**: the parsed query restricted to those hashes. The limit counts books:
//!    the best K = 200 pages are fetched and grouped by item; while fewer books than
//!    asked for are filled and more pages exist, K doubles.
//! 3. **Results**: per book its best pages with a snippet (~300 characters of the stored
//!    text around the matches) and a citation (full hash, physical page index, label).
//!    The same content at several paths is one hash, so duplicates show once.

use super::{
    engine::Correction,
    query::{fold, parse, Query, Term},
    store::{StoredUnit, TextIndex},
};
use crate::{catalog::ContentFilter, ContentHash, ContentState, ReadOnlyLibrary, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Pages fetched in the first round (§6.2).
const FIRST_FETCH: usize = 200;
/// Most pages fetched in one search.
const MAX_FETCH: usize = 25_600;
/// Characters of a snippet.
pub const SNIPPET_CHARS: usize = 300;

/// What to search and how many results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchOptions {
    pub filter: ContentFilter,
    /// Books (items) to return.
    pub books: usize,
    /// Best pages shown per book.
    pub pages_per_book: usize,
}

impl Default for SearchOptions {
    fn default() -> Self {
        SearchOptions {
            filter: ContentFilter::default(),
            books: 50,
            pages_per_book: 3,
        }
    }
}

/// Where in a file a citation points (§6.3): a physical page index (PDF), or a spine
/// index and a character offset into that spine document's text content (EPUB; a
/// plain-text or HTML file is spine 0). Serialized like the reader's `ContentAt`
/// (`{"page":n}` or `{"spine":s,"offset":o}`), so a hit opens with it as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Locator {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spine: Option<u32>,
    /// Character offset, in UTF-16 units (as the reader's JavaScript counts them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
}

impl Locator {
    pub fn page(page: u32) -> Locator {
        Locator {
            page: Some(page),
            ..Locator::default()
        }
    }

    pub fn text(spine: u32, offset: u32) -> Locator {
        Locator {
            page: None,
            spine: Some(spine),
            offset: Some(offset),
        }
    }

    /// Where a stored unit starts.
    fn of(unit: &StoredUnit) -> Locator {
        match unit.spine {
            Some(spine) => Locator::text(spine, unit.char_from.unwrap_or(0)),
            None => Locator::page(unit.n),
        }
    }
}

/// A stable, content-based reference to a page or a place in a section (§6.3, §7.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Citation {
    /// The full content hash (never a prefix).
    pub hash: ContentHash,
    /// Where: `page` for a PDF, `spine` and `offset` for an EPUB or text file.
    #[serde(flatten)]
    pub at: Locator,
    /// Printed page label ("195", "iv"), when the PDF defines one.
    pub label: Option<String>,
    /// Machine form: `b3:<64 hex>#p=<page>` or `b3:<64 hex>#spine=<s>&char=<offset>`.
    pub cite: String,
}

impl Citation {
    pub fn new(hash: ContentHash, at: Locator, label: Option<String>) -> Citation {
        let place = match (at.page, at.spine) {
            (Some(page), _) => format!("p={page}"),
            (None, Some(spine)) => format!("spine={spine}&char={}", at.offset.unwrap_or(0)),
            (None, None) => "p=0".to_owned(),
        };
        Citation {
            cite: format!("{hash}#{place}"),
            hash,
            at,
            label,
        }
    }

    /// A PDF page.
    pub fn page(hash: ContentHash, page: u32, label: Option<String>) -> Citation {
        Citation::new(hash, Locator::page(page), label)
    }
}

/// Read the place of a citation: `b3:<hash>#p=<page>` or
/// `b3:<hash>#spine=<s>&char=<offset>` (the hash part as written, for the caller to
/// resolve). `None` when it is not one.
pub fn parse_citation(cite: &str) -> Option<(&str, Locator)> {
    let (hash, place) = cite.split_once('#')?;
    if let Some(page) = place.strip_prefix("p=") {
        return Some((hash, Locator::page(page.parse().ok()?)));
    }
    let mut spine = None;
    let mut offset = None;
    for part in place.split('&') {
        match part.split_once('=')? {
            ("spine", v) => spine = Some(v.parse().ok()?),
            ("char", v) => offset = Some(v.parse().ok()?),
            _ => return None,
        }
    }
    Some((hash, Locator::text(spine?, offset.unwrap_or(0))))
}

/// One matching page.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PageHit {
    pub citation: Citation,
    /// Generation of the stored text the snippet comes from.
    pub gen: u32,
    /// Outline path of the page ("Chapter 9: Combat › Grappling").
    pub heading: Option<String>,
    /// ~300 characters around the matches, whitespace collapsed.
    pub snippet: String,
    /// `[start, end)` character offsets of matched words in `snippet`.
    pub highlights: Vec<[usize; 2]>,
    /// Matched words on the whole page ("3 matches").
    pub matches: usize,
    pub score: f64,
    /// Media type of the content (`application/pdf`, `application/epub+zip`).
    pub media_type: String,
    /// Locations of this content on this computer or online-only: more than one means
    /// duplicates, shown once.
    pub copies: u32,
    /// A present location of this content (catalog path), to open that exact file.
    pub path: Option<String>,
    /// No location of this content is on this computer (opening offers a download).
    pub online_only: bool,
}

/// One book (item) with its best pages.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BookHit {
    pub item_uid: String,
    pub title: String,
    /// The item's place in the hierarchy, outermost first (empty when it has none).
    pub place: Vec<String>,
    pub pages: Vec<PageHit>,
    /// Matching pages found in this book (among those fetched).
    pub matched_pages: usize,
    /// More pages of this book matched than are shown ("more in this book": search
    /// again with [`ContentFilter::item_uids`]).
    pub more_pages: bool,
}

/// What a search found.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SearchResults {
    /// The query as understood.
    pub query: String,
    pub books: Vec<BookHit>,
    /// More books matched than were returned.
    pub more_books: bool,
    /// Misspelled words replaced by close spellings.
    pub corrections: Vec<Correction>,
    /// Content hashes the filters allowed (live, with text or not).
    pub searched: usize,
}

/// The stored text of one page ([`page`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageText {
    pub citation: Citation,
    pub gen: u32,
    pub heading: Option<String>,
    pub text: String,
    pub needs_ocr: bool,
    pub item_uid: Option<String>,
    /// A present location of this content (catalog path).
    pub path: Option<String>,
}

/// Search `index` for `text` within what `options` allows.
pub fn search(
    library: &ReadOnlyLibrary,
    index: &TextIndex,
    text: &str,
    options: &SearchOptions,
) -> Result<SearchResults> {
    let query = parse(text);
    let states: HashMap<ContentHash, ContentState> = library
        .content_states(Some(&options.filter))?
        .into_iter()
        .filter(ContentState::live)
        .map(|s| (s.hash, s))
        .collect();
    let mut results = SearchResults {
        query: query.to_string(),
        searched: states.len(),
        ..SearchResults::default()
    };
    if query.is_empty() || states.is_empty() || options.books == 0 {
        return Ok(results);
    }
    let mut hashes: Vec<ContentHash> = states.keys().copied().collect();
    hashes.sort_unstable();
    // One read transaction: the hits and the text they show are one snapshot.
    let conn = index.conn();
    let tx = conn.unchecked_transaction()?;
    let mut k = FIRST_FETCH;
    let (hits, corrections) = loop {
        let found = index.engine().search(&tx, &query, Some(&hashes), k)?;
        let books = {
            let mut seen = std::collections::HashSet::new();
            found
                .hits
                .iter()
                .filter_map(|h| states.get(&h.hash))
                .filter(|s| seen.insert(s.item_uid.as_str()))
                .count()
        };
        if books > options.books || found.hits.len() < k || k >= MAX_FETCH {
            break (found.hits, found.corrections);
        }
        k *= 2;
    };
    results.corrections = corrections;
    let query = results
        .corrections
        .iter()
        .fold(query, |q, c| q.replace_word(&c.from, &c.to));
    results.query = query.to_string();
    // Group by item, best page first; the order of books is that of their best page.
    let mut order: Vec<&str> = Vec::new();
    let mut groups: HashMap<&str, Vec<_>> = HashMap::new();
    for hit in &hits {
        let Some(state) = states.get(&hit.hash) else {
            continue;
        };
        let group = groups.entry(state.item_uid.as_str()).or_default();
        if group.is_empty() {
            order.push(state.item_uid.as_str());
        }
        group.push(hit);
    }
    results.more_books = order.len() > options.books;
    for uid in order.into_iter().take(options.books) {
        let group = &groups[uid];
        let mut pages = Vec::new();
        for hit in group.iter().take(options.pages_per_book) {
            let Some(unit) = index.unit(&hit.hash, Some(hit.gen), hit.n)? else {
                continue;
            };
            // From the searched text: a running head is not what matched.
            let searched = super::clean::strip_running(&unit.text, &unit.running);
            let (snippet, highlights, matches) = snippet_counted(&searched, &query, SNIPPET_CHARS);
            let state = &states[&hit.hash];
            pages.push(PageHit {
                citation: Citation::new(hit.hash, Locator::of(&unit), unit.label.clone()),
                gen: hit.gen,
                heading: unit.heading,
                snippet,
                highlights,
                matches,
                score: hit.score,
                media_type: state.media_type.clone(),
                copies: state.present + state.pending,
                path: present_path(library, &hit.hash)?,
                online_only: state.present == 0,
            });
        }
        let title = states[&group[0].hash].item_title.clone();
        results.books.push(BookHit {
            item_uid: uid.to_owned(),
            title,
            place: place_of(library, uid)?,
            matched_pages: group.len(),
            more_pages: group.len() > pages.len(),
            pages,
        });
    }
    drop(tx);
    Ok(results)
}

/// The names of item `uid`'s assigned place, outermost first (not a suggested one).
fn place_of(library: &ReadOnlyLibrary, uid: &str) -> Result<Vec<String>> {
    Ok(match library.item_get(uid)? {
        Some(detail) if !detail.item.path_suggested => {
            detail.item.path.into_iter().map(|n| n.name).collect()
        }
        _ => Vec::new(),
    })
}

/// The first present location of `hash` (catalog path).
fn present_path(library: &ReadOnlyLibrary, hash: &ContentHash) -> Result<Option<String>> {
    Ok(library
        .locations_by_hash(hash)
        .map(|locs| {
            locs.into_iter()
                .find(|l| l.state == "present")
                .map(|l| l.path)
        })
        .unwrap_or(None))
}

/// The stored text at `at` in `hash` (citation resolution, `archivist page`): a PDF
/// page, or the EPUB / text section holding that offset of that spine document.
pub fn page(
    library: &ReadOnlyLibrary,
    index: &TextIndex,
    hash: &ContentHash,
    at: Locator,
) -> Result<Option<PageText>> {
    let unit = match (at.page, at.spine) {
        (Some(n), _) => index.unit(hash, None, n)?,
        (None, Some(spine)) => index.unit_at(hash, spine, at.offset.unwrap_or(0))?,
        (None, None) => None,
    };
    let Some(unit) = unit else {
        return Ok(None);
    };
    Ok(Some(PageText {
        citation: Citation::new(*hash, Locator::of(&unit), unit.label.clone()),

        gen: unit.gen,
        heading: unit.heading,
        text: unit.text,
        needs_ocr: unit.needs_ocr,
        item_uid: library.item_uid_by_hash(hash).ok().flatten(),
        path: present_path(library, hash)?,
    }))
}

/// Whether the text token `token` (folded) matches the query token `word`: equal, or
/// (for a stemmed word) sharing its stem-like prefix. Only for picking and marking
/// snippet words; the engine decides what matches.
fn token_matches(token: &str, word: &str, stemmed: bool) -> bool {
    if token == word {
        return true;
    }
    if !stemmed {
        return false;
    }
    let len = word.chars().count();
    let keep = len.saturating_sub(3).max(3).min(len);
    let prefix: String = word.chars().take(keep).collect();
    token.starts_with(&prefix) && token.chars().count() <= len + 4
}

/// The best window of about `width` characters of `text` around the query's words,
/// whitespace collapsed, with the matched words' character ranges in it.
pub fn snippet(text: &str, query: &Query, width: usize) -> (String, Vec<[usize; 2]>) {
    let (snippet, highlights, _) = snippet_counted(text, query, width);
    (snippet, highlights)
}

/// [`snippet`], plus how many words of the whole `text` match.
pub fn snippet_counted(
    text: &str,
    query: &Query,
    width: usize,
) -> (String, Vec<[usize; 2]>, usize) {
    let chars: Vec<char> = text.chars().collect();
    let words: Vec<(String, bool, usize)> = query
        .positive_terms()
        .enumerate()
        .flat_map(|(i, t)| {
            let stemmed = matches!(t, Term::Word(_));
            t.tokens()
                .iter()
                .map(move |w| (w.clone(), stemmed, i))
                .collect::<Vec<_>>()
        })
        .collect();
    // Tokens of the text: (start, end, term index) for those that match.
    let mut matches: Vec<(usize, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i].is_alphanumeric() {
            i += 1;
        }
        let token = fold(&chars[start..i].iter().collect::<String>());
        if let Some((_, _, term)) = words
            .iter()
            .find(|(w, stemmed, _)| token_matches(&token, w, *stemmed))
        {
            matches.push((start, i, *term));
        }
    }
    // The window with the most distinct terms, then the most matches.
    let lead = width / 6;
    let mut best = (0usize, 0usize, 0usize); // (start, distinct, count)
    for &(start, _, _) in &matches {
        let from = start.saturating_sub(lead);
        let inside: Vec<_> = matches
            .iter()
            .filter(|(s, e, _)| *s >= from && *e <= from + width)
            .collect();
        let mut distinct: Vec<usize> = inside.iter().map(|m| m.2).collect();
        distinct.sort_unstable();
        distinct.dedup();
        if (distinct.len(), inside.len()) > (best.1, best.2) {
            best = (from, distinct.len(), inside.len());
        }
    }
    let mut from = best.0;
    if from > 0 {
        // Start at a word boundary.
        while from < chars.len() && !chars[from - 1].is_whitespace() && from < best.0 + 20 {
            from += 1;
        }
    }
    let mut to = (from + width).min(chars.len());
    if to < chars.len() {
        let mut back = to;
        while back > from + width / 2 && !chars[back].is_whitespace() {
            back -= 1;
        }
        if back > from + width / 2 {
            to = back;
        }
    }
    let mut out = String::new();
    let mut highlights = Vec::new();
    let mut pending_space = false;
    if from > 0 {
        out.push('…');
    }
    let mut count = out.chars().count();
    let mut open: Option<(usize, usize)> = None; // (end in text, start in out)
    for (pos, &c) in chars.iter().enumerate().take(to).skip(from) {
        if let Some((end, start)) = open {
            if pos == end {
                highlights.push([start, count]);
                open = None;
            }
        }
        if c.is_whitespace() {
            pending_space = count > 0;
            continue;
        }
        if pending_space {
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if open.is_none() {
            if let Some(&(_, end, _)) = matches.iter().find(|(s, _, _)| *s == pos) {
                open = Some((end, count));
            }
        }
        out.push(c);
        count += 1;
    }
    if let Some((_, start)) = open {
        highlights.push([start, count]);
    }
    if to < chars.len() {
        out.push('…');
    }
    (out, highlights, matches.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_center_on_the_matches_and_mark_them() {
        let text = format!(
            "{} You can grapple a creature.\nThe grappling rules\n follow. {}",
            "filler ".repeat(100),
            "tail ".repeat(100)
        );
        let (s, h) = snippet(&text, &parse("grappling rules"), 120);
        assert!(s.starts_with('…') && s.ends_with('…'), "{s}");
        assert!(s.chars().count() <= 124, "{s}");
        let marked: Vec<String> = h
            .iter()
            .map(|[a, b]| s.chars().skip(*a).take(b - a).collect())
            .collect();
        assert_eq!(marked, ["grapple", "grappling", "rules"]);
        assert_eq!(snippet_counted(&text, &parse("grappling rules"), 120).2, 3);
        assert!(!s.contains('\n'));
        // No match: the start of the page.
        let (s, h) = snippet("Short page.", &parse("dragon"), 300);
        assert_eq!((s.as_str(), h.len()), ("Short page.", 0));
    }
}
