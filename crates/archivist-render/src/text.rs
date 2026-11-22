//! `--text`: every page's text, page labels and the outline, for the search index
//! (indexing design §3), read with PDFium in this crash-isolated process.
//!
//! JSON lines on stdout, flushed as they are written, so a book of any size streams
//! without a limit on the whole:
//!
//! 1. a header: `{"ok":true,"pages":N,"labels":true|false}` (`labels`: page 1 has a
//!    page label, which a document with a `/PageLabels` tree always gives it);
//! 2. one line per page, in order, `n` the physical 0-based index:
//!    `{"page":n,"label":"195","chars":C,"text":"…"}`. `label` is left out when the page
//!    has none. `text` is PDFium's page text with control characters other than newline
//!    and tab removed and nothing else changed (clean-up belongs to the index), at most
//!    [`MAX_PAGE_CHARS`] characters; `chars` is the number of characters in `text`.
//!    `"truncated":true` when the cap cut it, `"failed":true` (and no text) when PDFium
//!    could not load the page or its text;
//! 3. the outline (bookmarks) in document order: `{"outline":[{"title":"…","depth":d,
//!    "page":p},…]}`, `depth` from 0, `page` the target's physical index (left out when
//!    the bookmark points nowhere in this document). At most [`MAX_OUTLINE`] entries,
//!    [`MAX_DEPTH`] levels, [`MAX_TITLE`] characters a title and [`MAX_OUTLINE_CHARS`]
//!    in all; `"truncated":true` when a cap was hit.
//!
//! Exit 0 after the outline line. A document that cannot be opened ends with the
//! one-shot exit codes (4 password, 5 unreadable, 6 too large, 8 no PDFium); one without
//! pages answers `"pages":0` and an outline. The watchdog first allows `--timeout`
//! for loading PDFium and opening the document, then [`limit`] for the whole run once
//! the page count is known (exit 7 past it).

use crate::{exit, Fail};
use pdfium_render::prelude::*;
use serde::Serialize;
use std::{
    io::Write,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Most characters of one page given out (a page of very small print has ~10 000).
/// `archivist_core::thumbs::render::MAX_PAGE_CHARS` checks the same.
pub const MAX_PAGE_CHARS: usize = 200_000;
/// Most outline entries looked at (also bounds a bookmark tree that loops).
pub const MAX_OUTLINE: usize = 10_000;
/// Deepest outline level kept (0 is the top).
pub const MAX_DEPTH: u32 = 16;
/// Longest bookmark title (characters).
pub const MAX_TITLE: usize = 500;
/// Most title characters in the whole outline (keeps its line a few MB at worst).
pub const MAX_OUTLINE_CHARS: usize = 1_000_000;
/// Longest page label (characters).
const MAX_LABEL: usize = 64;
/// Pages counted in [`limit`]: beyond this a document gets no more time.
pub const MAX_TIMED_PAGES: u64 = 20_000;
/// Pages per `--timeout` in [`limit`].
pub const PAGES_PER_TIMEOUT: u64 = 60;

/// Time for a whole `--text` run of a document of `pages` pages:
/// `timeout × (1 + min(pages, 20 000) / 60)`, e.g. 15 s + 250 ms a page with the default
/// 15 s. `archivist_core::thumbs::render::text_limit` is the same formula.
pub fn limit(timeout: Duration, pages: u64) -> Duration {
    let pages = pages.min(MAX_TIMED_PAGES);
    let ms = timeout.as_millis() as u64;
    Duration::from_millis(ms.saturating_add(ms.saturating_mul(pages) / PAGES_PER_TIMEOUT))
}

/// When the process must be done by; read by the watchdog.
pub struct Deadline(Mutex<Instant>);

impl Deadline {
    fn set(&self, at: Instant) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = at;
    }
}

/// Start the watchdog: exit 7 once the deadline (at first `timeout` from now) passes.
pub fn start_watchdog(timeout: Duration) -> Arc<Deadline> {
    let deadline = Arc::new(Deadline(Mutex::new(Instant::now() + timeout)));
    let seen = deadline.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(50));
        let at = *seen.0.lock().unwrap_or_else(|e| e.into_inner());
        if Instant::now() > at {
            eprintln!("archivist-render: the text was not read in time");
            std::process::exit(i32::from(exit::TIMEOUT));
        }
    });
    deadline
}

/// Page text as given out: control characters other than newline and tab removed, at
/// most [`MAX_PAGE_CHARS`] characters. Also says whether the cap cut it.
fn page_text(raw: &str) -> (String, bool) {
    let mut kept = raw
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t');
    let text: String = kept.by_ref().take(MAX_PAGE_CHARS).collect();
    let truncated = kept.next().is_some();
    (text, truncated)
}

/// A label or a title: no control characters, at most `max` characters, trimmed;
/// `None` when nothing is left.
fn one_line(value: &str, max: usize) -> Option<String> {
    let value: String = value
        .chars()
        .filter(|c| !c.is_control())
        .take(max)
        .collect();
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

#[derive(Serialize)]
struct Header {
    ok: bool,
    pages: i32,
    labels: bool,
}

#[derive(Serialize)]
struct Page {
    page: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    chars: usize,
    text: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    truncated: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    failed: bool,
}

#[derive(Serialize)]
pub(crate) struct Entry {
    title: String,
    depth: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    page: Option<i32>,
}

#[derive(Serialize)]
struct Outline {
    outline: Vec<Entry>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    truncated: bool,
}

fn read_page(pages: &PdfPages, index: i32) -> Page {
    let mut out = Page {
        page: index,
        label: None,
        chars: 0,
        text: String::new(),
        truncated: false,
        failed: true,
    };
    // The page (and its text page) is closed again before the next one is loaded.
    let Ok(page) = pages.get(index) else {
        return out;
    };
    out.label = page.label().and_then(|l| one_line(l, MAX_LABEL));
    let Ok(text) = page.text() else {
        return out;
    };
    let (text, truncated) = page_text(&text.all());
    out.chars = text.chars().count();
    out.text = text;
    out.truncated = truncated;
    out.failed = false;
    out
}

/// The physical page index a bookmark points at, if it is in this document.
fn target(bookmark: &PdfBookmark, pages: i32) -> Option<i32> {
    let index = match bookmark.destination() {
        Some(dest) => dest.page_index().ok(),
        None => bookmark.action().and_then(|action| {
            action
                .as_local_destination_action()
                .and_then(|local| local.destination().ok())
                .and_then(|dest| dest.page_index().ok())
        }),
    }?;
    (0..pages).contains(&index).then_some(index)
}

/// The outline in document order, within the caps (`true`: a cap was hit).
fn outline(document: &PdfDocument, pages: i32) -> (Vec<Entry>, bool) {
    outline_within(document, pages, MAX_OUTLINE, MAX_OUTLINE_CHARS)
}

/// The outline in document order, at most `max_entries` entries looked at and
/// `max_chars` title characters in all (`true`: a cap was hit). `--serve` answers
/// `outline` with smaller caps than `--text`.
pub(crate) fn outline_within(
    document: &PdfDocument,
    pages: i32,
    max_entries: usize,
    max_chars: usize,
) -> (Vec<Entry>, bool) {
    let mut entries = Vec::new();
    let mut truncated = false;
    let mut chars = 0usize;
    let mut visited = 0usize;
    // Depth first without recursion: the next sibling waits under the first child.
    let mut stack: Vec<(PdfBookmark, u32)> = document
        .bookmarks()
        .root()
        .map(|b| (b, 0))
        .into_iter()
        .collect();
    while let Some((bookmark, depth)) = stack.pop() {
        if visited >= max_entries {
            truncated = true;
            break;
        }
        visited += 1;
        if let Some(next) = bookmark.next_sibling() {
            stack.push((next, depth));
        }
        if let Some(child) = bookmark.first_child() {
            if depth + 1 < MAX_DEPTH {
                stack.push((child, depth + 1));
            } else {
                truncated = true;
            }
        }
        let Some(title) = bookmark.title().and_then(|t| one_line(&t, MAX_TITLE)) else {
            continue;
        };
        chars += title.chars().count();
        if chars > max_chars {
            truncated = true;
            break;
        }
        entries.push(Entry {
            title,
            depth,
            page: target(&bookmark, pages),
        });
    }
    (entries, truncated)
}

fn line(out: &mut impl Write, value: &impl Serialize) -> Result<(), Fail> {
    serde_json::to_writer(&mut *out, value)
        .map_err(std::io::Error::other)
        .and_then(|()| out.write_all(b"\n"))
        .and_then(|()| out.flush())
        .map_err(|e| Fail(exit::ERROR, format!("cannot write the answer: {e}")))
}

/// Stream the document's text; `started` is when the process began (the watchdog's
/// whole-run deadline counts from it).
pub fn run(
    document: &PdfDocument,
    deadline: &Deadline,
    started: Instant,
    timeout: Duration,
) -> Result<(), Fail> {
    let pages = document.pages();
    let count = pages.len().max(0);
    deadline.set(started + limit(timeout, count as u64));
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    // Page 1 is read before the header, which says whether it has a label.
    let first = (count > 0).then(|| read_page(pages, 0));
    let header = Header {
        ok: true,
        pages: count,
        labels: first.as_ref().is_some_and(|p| p.label.is_some()),
    };
    line(&mut out, &header)?;
    if let Some(first) = first {
        line(&mut out, &first)?;
    }
    for index in 1..count {
        line(&mut out, &read_page(pages, index))?;
    }
    let (outline, truncated) = outline(document, count);
    line(&mut out, &Outline { outline, truncated })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_text_keeps_newlines_and_tabs_and_is_capped() {
        assert_eq!(
            page_text("a\r\nb\tc\u{0}\u{2}d\u{7f} é"),
            ("a\nb\tcd é".to_owned(), false)
        );
        let (text, truncated) = page_text(&"x".repeat(MAX_PAGE_CHARS + 1));
        assert_eq!(text.len(), MAX_PAGE_CHARS);
        assert!(truncated);
        let (text, truncated) = page_text(&"ü".repeat(MAX_PAGE_CHARS));
        assert_eq!(text.chars().count(), MAX_PAGE_CHARS);
        assert!(!truncated);
    }

    #[test]
    fn labels_and_titles_are_one_trimmed_line() {
        assert_eq!(one_line(" iv\n", MAX_LABEL).as_deref(), Some("iv"));
        assert_eq!(one_line("\u{0} ", MAX_LABEL), None);
        assert_eq!(
            one_line(&"t".repeat(1000), MAX_TITLE).map(|t| t.len()),
            Some(MAX_TITLE)
        );
    }

    #[test]
    fn the_time_limit_grows_with_the_pages_up_to_a_cap() {
        let t = Duration::from_secs(15);
        assert_eq!(limit(t, 0), t);
        assert_eq!(limit(t, 60), Duration::from_secs(30));
        assert_eq!(limit(t, 1000), Duration::from_secs(265));
        assert_eq!(limit(t, u64::MAX), limit(t, MAX_TIMED_PAGES));
    }

    #[test]
    fn page_lines_leave_out_what_is_not_there() {
        let page = Page {
            page: 3,
            label: None,
            chars: 2,
            text: "hi".into(),
            truncated: false,
            failed: false,
        };
        assert_eq!(
            serde_json::to_string(&page).unwrap(),
            r#"{"page":3,"chars":2,"text":"hi"}"#
        );
    }
}
