//! The in-app reader (design §9.1): open books, their pages through the
//! `archivist-page` URI scheme, reading progress and status.
//!
//! `reader_open` picks the item's readable file and opens it (a comic or image is
//! listed, a folder of images is listed as one comic of its image files, a PDF gets
//! its own `archivist-render --serve` helper, an EPUB only its path)
//! under a fresh token: 128 random bits, known only to the webview that asked. Pages
//! are then served as `archivist-page://localhost/<token>/<n>` (Windows:
//! `http://archivist-page.localhost/<token>/<n>`; PDFs take `?w=<pixels>`; a page
//! asked for again after it couldn't be shown carries `retry=<n>`; an EPUB is
//! never sent whole: `<token>/entries` lists its files, `<token>/entry?n=<name>` is one
//! of them, at most `MAX_EPUB_ENTRY_BYTES`). A request can only reach the book its token names, and the token
//! dies with `reader_close`, when another book pushes the oldest out
//! ([`MAX_BOOKS`], [`MAX_PDFS`]) and when the library closes. Nothing else of the
//! filesystem is reachable this way.
//!
//! Progress is written through the library's writer; while a scan or Organize holds it,
//! changes wait in [`crate::state::OpenLibrary`] and are written once it is free (at
//! the latest when the library closes).

use crate::{
    dto::{ContentAt, ItemSummary, ReaderBook, ReaderContent, ReaderState},
    files, items, reader_log,
    state::{lock, AppState},
};
use archivist_core::{
    catalog::{reading, BlobInfo, ItemDetail, ReadingUpdate},
    reader::{BookKind, ComicBook, OutlineItem, PageFind, PdfBook, ReaderError},
    Catalog, ContentHash, Roots,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};
use tauri::{
    http::{header, Request, Response, StatusCode},
    AppHandle, Manager, Runtime,
};

/// The URI scheme pages are served on.
pub const SCHEME: &str = "archivist-page";
/// Books open at once (the oldest is closed when another opens): one per reader tab (the
/// app keeps at most 6) and a couple more for tabs being opened and closed.
pub const MAX_BOOKS: usize = 8;
/// PDFs open at once: each has a helper process (which ends itself when idle).
pub const MAX_PDFS: usize = 6;
/// Default width of a PDF page when the request names none.
const DEFAULT_WIDTH: u32 = 1200;

pub const OFFLINE: &str = "Make it available offline to read it.";
pub const NOT_READABLE: &str =
    "Archivist can't show this kind of file. Use Open to read it in another app.";
pub const NO_RENDERER: &str =
    "PDF pages can't be shown on this computer. Open it in your PDF app instead.";
pub const CLOSED: &str = "This book was closed. Please open it again.";
/// A PDF over the page renderer's size cap (4 GiB).
pub const TOO_LARGE: &str = "This PDF is too large to show here. Open it in your PDF app.";
/// The helper that draws or unpacks pages crashed (the details go to the log).
pub const STOPPED: &str = "The program that draws the pages stopped on this page.";
pub const GONE: &str = "That file can't be found. It may have been moved or deleted.";
/// `reader_open_content`: no file of the content (nor of a newer version) is here.
pub const MISSING: &str =
    "That file is missing. It is no longer in the library, or it can't be found.";
/// `reader_open_content`: the catalog doesn't know the content.
pub const UNKNOWN: &str = "That file isn't in this library.";
/// `reader_open_content`: not a full content hash.
pub const BAD_HASH: &str = "That isn't a full content hash.";

pub enum Book {
    Comic(ComicBook),
    Pdf(Box<PdfBook>),
    Epub(Mutex<PathBuf>),
}

impl Book {
    fn kind(&self) -> &'static str {
        match self {
            Book::Comic(_) => "comic",
            Book::Pdf(_) => "pdf",
            Book::Epub(_) => "epub",
        }
    }

    fn relocate(&self, path: &Path) {
        match self {
            Book::Comic(b) => b.relocate(path),
            Book::Pdf(b) => b.relocate(path),
            Book::Epub(p) => *lock(p) = path.to_owned(),
        }
    }
}

/// An open book.
pub struct Session {
    pub uid: String,
    pub hash: ContentHash,
    /// Key of reader choices shared by the item's series (`rtl:<key>`).
    pub series: String,
    /// Opened from a search hit or a citation: reading progress is left alone (indexing
    /// design §6.4, decided by the owner: looking something up is not reading).
    pub lookup: bool,
    pub book: Book,
    /// A folder of images: the content of each page, in the book's order (to find the
    /// files again after Organize moved them).
    pages: Vec<ContentHash>,
    /// Where the file was when last opened or found again.
    path: Mutex<PathBuf>,
    used: Mutex<Instant>,
}

/// The books open in the library, by token.
#[derive(Default)]
pub struct Books {
    open: Mutex<HashMap<String, Arc<Session>>>,
}

impl Books {
    pub fn get(&self, token: &str) -> Option<Arc<Session>> {
        let open = lock(&self.open);
        let session = open.get(token)?.clone();
        *lock(&session.used) = Instant::now();
        Some(session)
    }

    /// Add a book; the least recently used ones go when there are too many.
    fn insert(&self, token: String, session: Session) {
        let mut open = lock(&self.open);
        let pdf = matches!(session.book, Book::Pdf(_));
        let evict = |open: &mut HashMap<String, Arc<Session>>, only_pdf: bool| {
            let oldest = open
                .iter()
                .filter(|(_, s)| !only_pdf || matches!(s.book, Book::Pdf(_)))
                .min_by_key(|(_, s)| *lock(&s.used))
                .map(|(t, _)| t.clone());
            if let Some(t) = oldest {
                open.remove(&t);
            }
        };
        while pdf
            && open
                .values()
                .filter(|s| matches!(s.book, Book::Pdf(_)))
                .count()
                >= MAX_PDFS
        {
            evict(&mut open, true);
        }
        while open.len() >= MAX_BOOKS {
            evict(&mut open, false);
        }
        open.insert(token, Arc::new(session));
    }

    pub fn remove(&self, token: &str) -> Option<Arc<Session>> {
        lock(&self.open).remove(token)
    }

    /// Whether item `uid` is open in the reader.
    pub fn is_open(&self, uid: &str) -> bool {
        lock(&self.open).values().any(|s| s.uid == uid)
    }
}

/// A token nobody can guess: 128 random bits.
fn new_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// What `reader_open` needs from the catalog: the file to read.
struct Chosen {
    kind: BookKind,
    hash: ContentHash,
    rel: String,
    abs: PathBuf,
    /// A folder of images: every image of it that is here, read as one book (`hash`,
    /// `rel` and `abs` are the main image's, or the first one's that is here).
    pages: Vec<(ContentHash, PathBuf)>,
}

fn is_present(state: &str) -> bool {
    state == "present"
}

/// Why [`pick`] found no file to open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoFile {
    /// A file the reader could show is online-only.
    Offline,
    /// Files are here, but none the reader can show.
    NotReadable,
    /// No file is here (missing, left out by the skip rules, or none at all).
    Absent,
}

/// The first present file of `blobs` (in that order) the reader can show.
fn pick<'a>(root: &Roots, blobs: impl IntoIterator<Item = &'a BlobInfo>) -> Result<Chosen, NoFile> {
    let (mut offline, mut here) = (false, false);
    for blob in blobs {
        for loc in &blob.locations {
            here |= is_present(&loc.state);
            let Some(kind) = BookKind::of(Path::new(&loc.path), &blob.media_type) else {
                continue;
            };
            if loc.state == "pending" {
                offline = true;
                continue;
            }
            if !is_present(&loc.state) {
                continue;
            }
            if let Ok(abs) = files::resolve(root, &loc.disk_path) {
                return Ok(Chosen {
                    kind,
                    hash: blob.hash,
                    rel: loc.path.clone(),
                    abs,
                    pages: Vec::new(),
                });
            }
        }
    }
    Err(if offline {
        NoFile::Offline
    } else if here {
        NoFile::NotReadable
    } else {
        NoFile::Absent
    })
}

/// The item's files, the one it stands for first. What belongs to a video (its poster, a
/// booklet) is left out: opening the item must play the video, not show the poster.
fn by_preference(detail: &ItemDetail) -> Vec<&BlobInfo> {
    let mut blobs: Vec<_> = detail.blobs.iter().collect();
    blobs.sort_by_key(|b| (!b.preferred, b.role != "main"));
    let video = blobs
        .first()
        .and_then(|b| b.locations.first())
        .is_some_and(|l| archivist_core::video::is_video(&l.path));
    if video {
        blobs.retain(|b| b.role == "main" || b.role == "alt-format");
    }
    blobs
}

/// The item's file the reader opens: the preferred one if it can be read, else a main
/// one, else any readable one; for a folder of images, all its images that are here.
/// `Err` says why there is none.
fn choose(root: &Roots, detail: &ItemDetail) -> Result<Chosen, String> {
    let blobs = by_preference(detail);
    let picked = if detail.is_image_folder() {
        pick_images(root, blobs)
    } else {
        pick(root, blobs)
    };
    let why = match picked {
        Ok(chosen) => return Ok(chosen),
        Err(why) => why,
    };
    if why == NoFile::Offline || detail.item.online_only {
        return Err(OFFLINE.into());
    }
    if detail
        .blobs
        .iter()
        .any(|b| b.locations.iter().any(|l| l.state == "missing"))
    {
        return Err(GONE.into());
    }
    Err(NOT_READABLE.into())
}

/// Every image of a folder of images whose file is here (one present location each),
/// as one book; the first of `blobs` (the main image) names it. Online-only and
/// missing images are left out.
fn pick_images<'a>(
    root: &Roots,
    blobs: impl IntoIterator<Item = &'a BlobInfo>,
) -> Result<Chosen, NoFile> {
    let mut pages = Vec::new();
    let mut first: Option<Chosen> = None;
    let mut why = NoFile::Absent;
    for blob in blobs {
        match pick(root, [blob]) {
            Ok(chosen) if chosen.kind == BookKind::Image => {
                pages.push((chosen.hash, chosen.abs.clone()));
                first.get_or_insert(chosen);
            }
            Ok(_) => why = why.max_with(NoFile::NotReadable),
            Err(other) => why = why.max_with(other),
        }
    }
    match first {
        Some(chosen) => Ok(Chosen {
            kind: BookKind::Comic,
            pages,
            ..chosen
        }),
        None => Err(why),
    }
}

impl NoFile {
    /// The more telling of two reasons: online-only, then not readable, then absent.
    fn max_with(self, other: NoFile) -> NoFile {
        let rank = |n: NoFile| match n {
            NoFile::Offline => 2,
            NoFile::NotReadable => 1,
            NoFile::Absent => 0,
        };
        if rank(other) > rank(self) {
            other
        } else {
            self
        }
    }
}

/// The kind of reader an item opens in (`comic`, `image`, `pdf`, `epub`), if any of
/// its files (present or online-only) can be read in the app. A folder of images
/// reads like a comic.
pub fn read_kind(detail: &ItemDetail) -> Option<String> {
    let blobs = by_preference(detail);
    let from_blobs = blobs.into_iter().find_map(|b| {
        b.locations
            .iter()
            // Neither missing files nor ones the skip rules now leave out ("excluded").
            .filter(|l| !matches!(l.state.as_str(), "missing" | "excluded"))
            .find_map(|l| BookKind::of(Path::new(&l.path), &b.media_type))
    });
    let from_placeholders = || {
        detail.placeholders.iter().find_map(|l| {
            let ext = Path::new(&l.path)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            let media = match ext.as_str() {
                "cbz" => "application/vnd.comicbook+zip",
                "cbr" => "application/vnd.comicbook-rar",
                "cb7" => "application/x-cb7",
                "pdf" => "application/pdf",
                "epub" => "application/epub+zip",
                "jpg" | "jpeg" => "image/jpeg",
                "png" => "image/png",
                _ => return None,
            };
            BookKind::of(Path::new(&l.path), media)
        })
    };
    from_blobs.or_else(from_placeholders).map(|k| {
        match k {
            BookKind::Comic => "comic",
            BookKind::Image if detail.is_image_folder() => "comic",
            BookKind::Image => "image",
            BookKind::Pdf => "pdf",
            BookKind::Epub => "epub",
        }
        .to_owned()
    })
}

/// Fill `progress` of item rows (0..1 for those read here).
pub fn fill_progress<'a>(reader: &Catalog, rows: impl IntoIterator<Item = &'a mut ItemSummary>) {
    let mut rows: Vec<&mut ItemSummary> = rows.into_iter().collect();
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let Ok(fractions) = reader.reading_fractions(&ids) else {
        return;
    };
    for row in rows.iter_mut() {
        row.progress = fractions.get(&row.id).copied();
    }
}

/// The series an item belongs to, for choices kept per series: its place in the
/// library (the deepest value), else the item itself.
fn series_key(detail: &ItemDetail) -> String {
    match detail.item.path.last() {
        Some(node) if detail.item.placed => format!("node:{}", node.id),
        _ => format!("item:{}", detail.item.uid),
    }
}

fn reader_err(e: ReaderError) -> String {
    match e {
        ReaderError::Io(e) if e.kind() == std::io::ErrorKind::NotFound => GONE.into(),
        ReaderError::Io(e) if archivist_core::cloud::is_not_local(&e) => OFFLINE.into(),
        ReaderError::Io(e) => format!("The file couldn't be read ({e})."),
        ReaderError::Unreadable(why) => format!("This file can't be shown ({why})."),
        ReaderError::TooLarge => TOO_LARGE.into(),
        ReaderError::Unavailable(_) => NO_RENDERER.into(),
        ReaderError::Crashed(_) => {
            "This document couldn't be opened. Try opening it in your PDF app.".into()
        }
        ReaderError::OutOfRange(_) => "This file has no pages.".into(),
    }
}

/// Open item `uid` in the reader.
pub fn open(state: &AppState, uid: &str) -> Result<ReaderBook, String> {
    // Find the file under the state lock; open it (which can take a moment for a big
    // archive or a PDF) outside it.
    let (root, session, detail, chosen) = state.with(|open| {
        let detail = open
            .read()
            .item_get(uid)
            .map_err(items::db_err)?
            .ok_or("This item no longer exists. Try refreshing the list.")?;
        let chosen = choose(&open.roots, &detail)?;
        Ok((open.root.clone(), open.session, detail, chosen))
    })?;
    open_chosen(state, &root, session, &detail, &chosen, false)
}

/// What [`find_content`] found for a content hash.
enum Content {
    /// A file to open; `newer` when it is a later version of the content asked for.
    File {
        detail: Box<ItemDetail>,
        chosen: Chosen,
        newer: bool,
    },
    /// Online-only: item uid and title, for the download offer.
    Offline { uid: String, title: String },
}

/// A present file of content `hash`, else of its newest later version that is here
/// (indexing design §6.4). The content's own online-only file comes before any later
/// version; one of a later version only when nothing is here at all.
fn find_content(catalog: &Catalog, root: &Roots, hash: &ContentHash) -> Result<Content, String> {
    let owner = |h: &ContentHash| -> Result<Option<ItemDetail>, String> {
        match catalog.item_uid_by_hash(h) {
            Ok(Some(uid)) => catalog.item_get(&uid).map_err(items::db_err),
            Ok(None) | Err(archivist_core::Error::HashNotFound(_)) => Ok(None),
            Err(e) => Err(items::db_err(e)),
        }
    };
    match catalog.item_uid_by_hash(hash) {
        Err(archivist_core::Error::HashNotFound(_)) => return Err(UNKNOWN.into()),
        Err(e) => return Err(items::db_err(e)),
        Ok(_) => {}
    }
    let newer = catalog.newer_versions(hash).map_err(items::db_err)?;
    let mut offline = None;
    for (i, h) in std::iter::once(*hash).chain(newer).enumerate() {
        let Some(detail) = owner(&h)? else {
            continue;
        };
        let Some(blob) = detail.blobs.iter().find(|b| b.hash == h) else {
            continue;
        };
        match pick(root, [blob]) {
            Ok(chosen) => {
                return Ok(Content::File {
                    detail: Box::new(detail),
                    chosen,
                    newer: i > 0,
                })
            }
            Err(NoFile::Offline) => {
                let found = Content::Offline {
                    uid: detail.item.uid.clone(),
                    title: detail.item.title.clone(),
                };
                if i == 0 {
                    return Ok(found);
                }
                offline.get_or_insert(found);
            }
            // The content itself is here but can't be shown: no other version stands in.
            Err(NoFile::NotReadable) if i == 0 => return Err(NOT_READABLE.into()),
            Err(_) => {}
        }
    }
    offline.ok_or_else(|| MISSING.into())
}

/// Open a file of content `hash` (a search hit or a citation) at `at` (indexing design
/// §6.4): not the item's preferred file, as [`open`] does. Same checks, token and
/// errors as [`open`]; `session` must name the library on screen.
pub fn open_content(
    state: &AppState,
    session: Option<u64>,
    hash: &str,
    at: ContentAt,
) -> Result<ReaderContent, String> {
    let hash = ContentHash::parse(hash).ok_or(BAD_HASH)?;
    let (root, session, found) = state.with_session(session, |open| {
        let found = find_content(&open.read(), &open.roots, &hash)?;
        Ok((open.root.clone(), open.session, found))
    })?;
    let (detail, chosen, newer) = match found {
        Content::Offline { uid, title } => return Ok(ReaderContent::OnlineOnly { uid, title }),
        Content::File {
            detail,
            chosen,
            newer,
        } => (detail, chosen, newer),
    };
    let book = open_chosen(state, &root, session, &detail, &chosen, true)?;
    let at = match book.kind.as_str() {
        "epub" => ContentAt {
            page: None,
            spine: Some(at.spine.unwrap_or(0)),
            offset: Some(at.offset.unwrap_or(0)),
        },
        _ => ContentAt {
            page: Some(at.page.unwrap_or(0).min(book.pages.saturating_sub(1))),
            spine: None,
            offset: None,
        },
    };
    Ok(ReaderContent::Open {
        book: Box::new(book),
        at,
        newer_version: newer,
    })
}

/// Where `terms` are on page `page` of open book `token`: a PDF page is searched by the
/// helper; other books have no page text here (an EPUB is searched in the webview).
pub fn find(
    state: &AppState,
    token: &str,
    page: u64,
    terms: &[String],
) -> Result<PageFind, String> {
    let session = state.with(|open| open.books.get(token).ok_or_else(|| CLOSED.to_owned()))?;
    let Book::Pdf(book) = &session.book else {
        return Ok(PageFind::default());
    };
    let page = usize::try_from(page).map_err(|_| "No such page.".to_owned())?;
    // Searched outside the state lock, like a page is drawn.
    match book.find(page, terms) {
        Ok(found) => Ok(found),
        Err(ReaderError::OutOfRange(_)) => Err("No such page.".into()),
        Err(e) => Err(reader_err(e)),
    }
}

/// One page of an open PDF where the terms were found, and how often.
#[derive(Debug, Clone, serde::Serialize)]
pub struct FoundPage {
    pub page: u64,
    pub matches: u64,
}

/// [`find_pages`]: the pages searched in one go, and where to carry on.
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FindPages {
    pub found: Vec<FoundPage>,
    /// The page to search from next, or None when the book was searched to the end.
    pub next: Option<u64>,
    pub pages: u64,
}

/// Time spent in one [`find_pages`] call before answering with what was found so far, so
/// the reader shows progress and a new search is not kept waiting.
const FIND_PAGES_BUDGET: std::time::Duration = std::time::Duration::from_millis(150);

/// Search open book `token` for `terms` page by page from page `from` up to (not
/// including) `until` (the end of the book when None), for as long as
/// [`FIND_PAGES_BUDGET`] allows: the reader's own find, which needs no index. A PDF's
/// pages are searched by its helper; other books have no text here (an EPUB is searched
/// in the webview, a comic has none).
pub fn find_pages(
    state: &AppState,
    token: &str,
    terms: &[String],
    from: u64,
    until: Option<u64>,
) -> Result<FindPages, String> {
    let session = state.with(|open| open.books.get(token).ok_or_else(|| CLOSED.to_owned()))?;
    let Book::Pdf(book) = &session.book else {
        return Ok(FindPages::default());
    };
    let pages = book.page_count();
    let end = until.map_or(pages, |u| {
        usize::try_from(u).unwrap_or(usize::MAX).min(pages)
    });
    let start = Instant::now();
    let mut out = FindPages {
        pages: pages as u64,
        ..FindPages::default()
    };
    let mut page = usize::try_from(from).unwrap_or(usize::MAX);
    let mut failures = 0;
    while page < end {
        // Searched outside the state lock, like a page is drawn.
        match book.find(page, terms) {
            Ok(found) if !found.matches.is_empty() => out.found.push(FoundPage {
                page: page as u64,
                matches: found.matches.len() as u64,
            }),
            Ok(_) => {}
            Err(ReaderError::OutOfRange(_)) => break,
            // A page the helper can't search is passed over; a few in a row end the search.
            Err(e) => {
                failures += 1;
                if failures >= 3 {
                    return Err(reader_err(e));
                }
                page += 1;
                continue;
            }
        }
        failures = 0;
        page += 1;
        if start.elapsed() >= FIND_PAGES_BUDGET {
            break;
        }
    }
    out.next = (page < end).then_some(page as u64);
    Ok(out)
}

/// The bookmarks of open book `token`: a PDF's from its helper (read once, kept);
/// nothing for other books. A helper that cannot answer (an older one, or one that
/// stopped) gives no outline rather than an error: the contents button just stays off.
pub fn outline(state: &AppState, token: &str) -> Result<Vec<OutlineItem>, String> {
    let session = state.with(|open| open.books.get(token).ok_or_else(|| CLOSED.to_owned()))?;
    let Book::Pdf(book) = &session.book else {
        return Ok(Vec::new());
    };
    // Asked outside the state lock, like a page is drawn.
    match book.outline() {
        Ok(outline) => Ok(outline),
        Err(e) => {
            eprintln!("archivist: no PDF outline: {e}");
            Ok(Vec::new())
        }
    }
}

/// Open `chosen`, a file of `detail`, under a fresh token; refused when the library
/// (`root`, `session`) was closed or replaced meanwhile. Opening normally marks an
/// unmarked item "Reading"; a `lookup` (a search hit, a citation) changes nothing.
fn open_chosen(
    state: &AppState,
    root: &Path,
    session: u64,
    detail: &ItemDetail,
    chosen: &Chosen,
    lookup: bool,
) -> Result<ReaderBook, String> {
    let book = match chosen.kind {
        BookKind::Comic if !chosen.pages.is_empty() => Book::Comic(
            ComicBook::files(chosen.pages.iter().map(|(_, p)| p.clone()).collect())
                .map_err(reader_err)?,
        ),
        BookKind::Comic => Book::Comic(ComicBook::open(&chosen.abs).map_err(reader_err)?),
        BookKind::Image => Book::Comic(ComicBook::image(&chosen.abs).map_err(reader_err)?),
        BookKind::Pdf => {
            let config = crate::thumbs::renderer().ok_or(NO_RENDERER)?;
            Book::Pdf(Box::new(
                PdfBook::open(
                    &config,
                    &chosen.abs,
                    archivist_core::reader::pdf::DEFAULT_IDLE,
                )
                .map_err(reader_err)?,
            ))
        }
        BookKind::Epub => {
            // Its directory read now, so a book that can't be shown says so before the
            // reader opens. The book's size doesn't matter: its files are served one at a time.
            archivist_core::reader::epub_entries(&chosen.abs).map_err(reader_err)?;
            Book::Epub(Mutex::new(chosen.abs.clone()))
        }
    };
    let (pages, sizes) = match &book {
        Book::Comic(b) => (b.page_count(), Vec::new()),
        Book::Pdf(b) => (b.page_count(), b.info().sizes.clone()),
        Book::Epub(_) => (0, Vec::new()),
    };
    let kind = if chosen.kind == BookKind::Image {
        "image"
    } else {
        book.kind()
    };
    // The content of each page, in the order the book sorted the files.
    let page_hashes = match &book {
        Book::Comic(b) if !chosen.pages.is_empty() => {
            let by_path: HashMap<&Path, ContentHash> = chosen
                .pages
                .iter()
                .map(|(h, p)| (p.as_path(), *h))
                .collect();
            b.page_files()
                .iter()
                .filter_map(|p| by_path.get(p.as_path()).copied())
                .collect()
        }
        _ => Vec::new(),
    };
    let series = series_key(detail);
    let token = new_token();
    let book_session = Session {
        uid: detail.item.uid.clone(),
        hash: chosen.hash,
        series: series.clone(),
        lookup,
        book,
        pages: page_hashes,
        path: Mutex::new(chosen.abs.clone()),
        used: Mutex::new(Instant::now()),
    };
    state.with(|open| {
        if open.root != root || open.session != session {
            return Err(CLOSED.into());
        }
        let uid = detail.item.uid.clone();
        let progress = open.reading_progress(&uid);
        let rtl = open.reading_pref(&format!("rtl:{series}")).as_deref() == Some("1");
        let reading = if lookup {
            open.reading_status(&uid)
        } else {
            open.reading_write(crate::state::ReadingOp::Opened(uid.clone()))
        };
        open.books.insert(token.clone(), book_session);
        Ok(ReaderBook {
            token: token.clone(),
            uid,
            kind: kind.into(),
            title: detail.item.title.clone(),
            pages: pages as u64,
            sizes,
            position: progress,
            reading,
            rtl,
            path: chosen.rel.clone(),
            lookup,
        })
    })
}

pub fn close(state: &AppState, token: &str) -> Result<(), String> {
    // Dropped outside the state lock (a PDF helper takes a moment to stop).
    let session = state.with(|open| {
        let session = open.books.remove(token);
        open.reading_flush();
        Ok(session)
    })?;
    drop(session);
    Ok(())
}

/// The reader moved to `update`; returns the reading status. A book opened from a
/// search hit or a citation saves nothing (indexing design §6.4).
pub fn progress(
    state: &AppState,
    token: &str,
    update: ReadingUpdate,
) -> Result<ReaderState, String> {
    state.with(|open| {
        let session = open.books.get(token).ok_or(CLOSED)?;
        if session.lookup {
            return Ok(ReaderState {
                reading: open.reading_status(&session.uid),
            });
        }
        let reading = open.reading_write(crate::state::ReadingOp::Progress(
            session.uid.clone(),
            update,
        ));
        Ok(ReaderState { reading })
    })
}

/// Read right to left (manga), remembered for the book's series.
pub fn set_rtl(state: &AppState, token: &str, rtl: bool) -> Result<(), String> {
    state.with(|open| {
        let session = open.books.get(token).ok_or(CLOSED)?;
        let key = format!("rtl:{}", session.series);
        open.reading_write(crate::state::ReadingOp::Pref(
            key,
            rtl.then(|| "1".to_owned()),
        ));
        Ok(())
    })
}

/// The user set the reading status in Details.
pub fn set_reading(state: &AppState, uid: &str, reading: &str) -> Result<ReaderState, String> {
    if !reading::STATUSES.contains(&reading) {
        return Err("That isn't a reading status.".into());
    }
    state.with(|open| {
        open.read()
            .item_get(uid)
            .map_err(items::db_err)?
            .ok_or("This item no longer exists. Try refreshing the list.")?;
        let reading = open.reading_write(crate::state::ReadingOp::Set(
            uid.to_owned(),
            reading.to_owned(),
        ));
        Ok(ReaderState { reading })
    })
}

// ---- The URI scheme ----------------------------------------------------------------

pub(crate) fn plain(status: StatusCode, message: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header("X-Content-Type-Options", "nosniff")
        .header(header::CACHE_CONTROL, "no-store")
        .body(message.as_bytes().to_vec())
        .expect("valid response")
}

fn bytes(mime: &str, body: Vec<u8>) -> Response<Vec<u8>> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header("X-Content-Type-Options", "nosniff")
        // Never a document that runs anything, even if opened on its own.
        .header("Content-Security-Policy", "default-src 'none'; sandbox")
        // A token is used once per opening: what was fetched under it never changes.
        .header(header::CACHE_CONTROL, "private, max-age=3600")
        .body(body)
        .expect("valid response")
}

/// `%xx`-decode a path segment (the webview encodes the `/` between token and page).
pub(crate) fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Some(b) = text
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `(token, page, width)` of a request path and query.
fn parse(path: &str, query: Option<&str>) -> Option<(String, String, Option<u32>)> {
    let path = decode(path);
    let mut parts = path.trim_start_matches('/').split('/');
    let token = parts.next()?.to_owned();
    let page = parts.next()?.to_owned();
    if parts.next().is_some() || token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let width = query.and_then(|q| {
        q.split('&')
            .find_map(|kv| kv.strip_prefix("w="))
            .and_then(|w| w.parse().ok())
    });
    Some((token, page, width))
}

/// Whether the reader asks for a page again that it couldn't show (`retry=<n>`).
fn is_retry(query: Option<&str>) -> bool {
    query.is_some_and(|q| q.split('&').any(|kv| kv.starts_with("retry=")))
}

/// The file of `session` (every page's file, for a folder of images), found again after
/// it moved (Organize ran meanwhile).
fn relocate<R: Runtime>(app: &AppHandle<R>, session: &Session) -> bool {
    let wanted: Vec<ContentHash> = if session.pages.is_empty() {
        vec![session.hash]
    } else {
        session.pages.clone()
    };
    let found = app.state::<AppState>().with(|open| {
        let detail = open
            .read()
            .item_get(&session.uid)
            .map_err(items::db_err)?
            .ok_or("gone")?;
        let path_of = |hash: &ContentHash| {
            detail
                .blobs
                .iter()
                .filter(|b| b.hash == *hash)
                .flat_map(|b| b.locations.iter())
                .filter(|l| is_present(&l.state))
                .find_map(|l| files::resolve(&open.roots, &l.disk_path).ok())
                .ok_or_else(|| "gone".to_owned())
        };
        wanted.iter().map(path_of).collect::<Result<Vec<_>, _>>()
    });
    match found {
        Ok(paths) if session.pages.is_empty() => {
            let Some(path) = paths.into_iter().next() else {
                return false;
            };
            session.book.relocate(&path);
            *lock(&session.path) = path;
            true
        }
        Ok(paths) => {
            let Book::Comic(book) = &session.book else {
                return false;
            };
            if let Some(first) = paths.first() {
                *lock(&session.path) = first.clone();
            }
            book.relocate_files(paths);
            true
        }
        Err(_) => false,
    }
}

/// Whether a failed page may be because the file moved (Organize ran meanwhile). The
/// backends say "not found" differently (an I/O error, or an archive or PDF that can't be
/// read), so anything but a bad page number or a missing renderer counts once the file is
/// no longer where the book was opened (S18).
fn may_have_moved(outcome: &Result<Response<Vec<u8>>, ReaderError>, session: &Session) -> bool {
    match outcome {
        Ok(_)
        | Err(ReaderError::OutOfRange(_) | ReaderError::Unavailable(_) | ReaderError::TooLarge) => {
            false
        }
        Err(ReaderError::Io(_)) => true,
        Err(_) => !lock(&session.path).exists(),
    }
}

/// The `n=` of a request's query, `%xx`-decoded: the file of an EPUB asked for.
fn entry_name(query: Option<&str>) -> Option<String> {
    query?
        .split('&')
        .find_map(|kv| kv.strip_prefix("n="))
        .map(|n| decode(&n.replace('+', " ")))
}

fn serve_once(
    session: &Session,
    page: &str,
    width: Option<u32>,
    query: Option<&str>,
) -> Result<Response<Vec<u8>>, ReaderError> {
    match &session.book {
        Book::Comic(book) => {
            let n: usize = page
                .parse()
                .map_err(|_| ReaderError::OutOfRange(usize::MAX))?;
            let (data, mime) = book.page(n)?;
            Ok(bytes(mime, data.to_vec()))
        }
        Book::Pdf(book) => {
            let n: usize = page
                .parse()
                .map_err(|_| ReaderError::OutOfRange(usize::MAX))?;
            let drawn = book.page(n, width.unwrap_or(DEFAULT_WIDTH))?;
            Ok(bytes("image/jpeg", drawn.bytes.to_vec()))
        }
        // The renderer lists the book's files (`entries`), then asks for each as it needs
        // it (`entry?n=<name>`): the book is never read whole.
        Book::Epub(path) => {
            let path = lock(path).clone();
            match page {
                "entries" => {
                    let entries = archivist_core::reader::epub_entries(&path)?;
                    let json = serde_json::to_vec(&entries)
                        .map_err(|e| ReaderError::Unreadable(e.to_string()))?;
                    Ok(bytes("application/json", json))
                }
                "entry" => {
                    let name = entry_name(query).ok_or(ReaderError::OutOfRange(0))?;
                    let data = archivist_core::reader::epub_entry(&path, &name)?;
                    Ok(bytes("application/octet-stream", data))
                }
                _ => Err(ReaderError::OutOfRange(0)),
            }
        }
    }
}

/// Log what happened to a page of a comic or PDF (an EPUB's renderer also asks for files
/// the book may not have: not a failure worth keeping).
fn log_page(
    session: &Session,
    page: &str,
    width: Option<u32>,
    started: Instant,
    what: &str,
    why: Option<String>,
) {
    if matches!(session.book, Book::Epub(_)) {
        return;
    }
    let width = width.map(|w| format!(" at {w} px")).unwrap_or_default();
    let why = why.map(|w| format!(": {w}")).unwrap_or_default();
    reader_log::write(&format!(
        "page {page} (from 0){width} of {} {what} after {} ms{why}",
        lock(&session.path).display(),
        started.elapsed().as_millis(),
    ));
}

/// Answer one request on the [`SCHEME`]. Only the book a token names can be reached.
pub fn respond<R: Runtime>(app: &AppHandle<R>, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    if request.method() != tauri::http::Method::GET {
        return plain(StatusCode::METHOD_NOT_ALLOWED, "Only GET.");
    }
    let uri = request.uri();
    let Some((token, page, width)) = parse(uri.path(), uri.query()) else {
        return plain(StatusCode::NOT_FOUND, "No such page.");
    };
    let session = app
        .state::<AppState>()
        .with(|open| open.books.get(&token).ok_or_else(|| CLOSED.to_owned()));
    let retry = is_retry(uri.query());
    let Ok(session) = session else {
        reader_log::write(&format!(
            "page {page} (from 0) not shown: its book is no longer open (retry: {retry})"
        ));
        return plain(StatusCode::NOT_FOUND, CLOSED);
    };
    if let (true, Book::Pdf(book), Ok(n)) = (retry, &session.book, page.parse()) {
        book.allow_retry(n);
    }
    let started = Instant::now();
    let mut outcome = serve_once(&session, &page, width, uri.query());
    if may_have_moved(&outcome, &session) {
        let first = outcome.as_ref().err().map(ToString::to_string);
        if relocate(app, &session) {
            log_page(
                &session,
                &page,
                width,
                started,
                "looked for the file again",
                first,
            );
            outcome = serve_once(&session, &page, width, uri.query());
        }
    }
    match &outcome {
        Err(e) => {
            let what = if retry { "failed again" } else { "failed" };
            log_page(&session, &page, width, started, what, Some(e.to_string()));
        }
        // With no failure logged before it, the page was lost in the window, not here.
        Ok(_) if retry => log_page(&session, &page, width, started, "served on a retry", None),
        Ok(_) => {}
    }
    match outcome {
        Ok(response) => response,
        Err(ReaderError::OutOfRange(_)) => plain(StatusCode::NOT_FOUND, "No such page."),
        Err(ReaderError::Crashed(_)) => plain(StatusCode::INTERNAL_SERVER_ERROR, STOPPED),
        Err(ReaderError::Unavailable(_)) => plain(StatusCode::SERVICE_UNAVAILABLE, NO_RENDERER),
        Err(ReaderError::Io(e)) => plain(
            StatusCode::NOT_FOUND,
            &format!("The file couldn't be read ({e})."),
        ),
        Err(ReaderError::Unreadable(why)) => plain(
            StatusCode::UNPROCESSABLE_ENTITY,
            &format!("This page can't be shown ({why})."),
        ),
        Err(ReaderError::TooLarge) => plain(StatusCode::UNPROCESSABLE_ENTITY, TOO_LARGE),
    }
}

/// Register the [`SCHEME`] on `builder`: requests are answered on their own thread,
/// only for the main window.
pub fn register<R: Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder.register_asynchronous_uri_scheme_protocol(SCHEME, |ctx, request, responder| {
        if ctx.webview_label() != "main" {
            responder.respond(plain(StatusCode::FORBIDDEN, "Not for this window."));
            return;
        }
        let app = ctx.app_handle().clone();
        let spawned = std::thread::Builder::new()
            .name("archivist-page".into())
            .spawn(move || responder.respond(respond(&app, &request)));
        if spawned.is_err() {
            eprintln!("archivist: could not start a page thread");
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_paths_name_a_token_and_a_page() {
        let token = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            parse(&format!("/{token}%2F12"), Some("w=1600")),
            Some((token.into(), "12".into(), Some(1600)))
        );
        assert_eq!(
            parse(&format!("/{token}/book"), None),
            Some((token.into(), "book".into(), None))
        );
        assert_eq!(parse("/short/1", None), None);
        assert_eq!(parse(&format!("/{token}/1/2"), None), None);
        assert_eq!(parse(&format!("/{token}"), None), None);
        assert_eq!(parse("/../../etc/passwd", None), None);
        assert_eq!(decode("a%2Fb%zz%2"), "a/b%zz%2");
    }

    #[test]
    fn a_retry_is_told_apart_from_a_first_request() {
        assert!(is_retry(Some("w=1600&retry=2")));
        assert!(is_retry(Some("retry=1")));
        assert!(!is_retry(Some("w=1600")));
        assert!(!is_retry(None));
    }

    #[test]
    fn a_movie_never_opens_its_poster_in_the_reader() {
        use archivist_core::{Library, NoProgress};
        use std::sync::atomic::AtomicBool;
        archivist_core::home::isolate_for_tests();
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Heat (1995)");
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["Heat (1995).mkv", "poster.jpg"] {
            std::fs::write(folder.join(name), name).unwrap();
        }
        let mut lib = Library::create(dir.path(), "Test", "movies").unwrap();
        let cancel = AtomicBool::new(false);
        lib.scan(&NoProgress, &cancel).unwrap();
        lib.analyze(&NoProgress, &cancel).unwrap();
        let items = lib
            .catalog()
            .items_query(&Default::default(), None, 10)
            .unwrap()
            .items;
        assert_eq!(items.len(), 1);
        let detail = lib.catalog().item_get(&items[0].uid).unwrap().unwrap();
        assert_eq!(detail.blobs.len(), 2);
        assert_eq!(read_kind(&detail), None);
        assert!(choose(&Roots::single(dir.path()), &detail).is_err());
    }

    #[test]
    fn a_folder_of_images_opens_as_one_comic_of_its_images() {
        use archivist_core::{Library, NoProgress};
        use std::sync::atomic::AtomicBool;
        archivist_core::home::isolate_for_tests();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("Art/Moebius")).unwrap();
        for name in ["p10.jpg", "p2.jpg", "p1.jpg"] {
            std::fs::write(root.join("Art/Moebius").join(name), name.as_bytes()).unwrap();
        }
        std::fs::create_dir_all(root.join("Maps")).unwrap();
        std::fs::write(root.join("Maps/world.png"), b"world").unwrap();
        // A TTRPG library scans images (comics and books libraries leave them out).
        let mut lib = Library::create(root, "Test", "ttrpg").unwrap();
        let cancel = AtomicBool::new(false);
        lib.scan(&NoProgress, &cancel).unwrap();
        lib.analyze(&NoProgress, &cancel).unwrap();
        let items = lib
            .catalog()
            .items_query(&Default::default(), None, 10)
            .unwrap()
            .items;
        assert_eq!(items.len(), 2);
        let detail = |title: &str| {
            let item = items.iter().find(|i| i.title == title).unwrap();
            lib.catalog().item_get(&item.uid).unwrap().unwrap()
        };

        let folder = detail("Moebius");
        assert_eq!(read_kind(&folder).as_deref(), Some("comic"));
        let chosen = choose(&Roots::single(root), &folder).unwrap();
        assert_eq!(chosen.kind, BookKind::Comic);
        assert_eq!(chosen.rel, "Art/Moebius/p1.jpg");
        assert_eq!(chosen.pages.len(), 3);
        let book = ComicBook::files(chosen.pages.into_iter().map(|(_, p)| p).collect()).unwrap();
        assert_eq!(book.page_names(), ["p1.jpg", "p2.jpg", "p10.jpg"]);
        assert_eq!(book.page(2).unwrap().0.as_slice(), b"p10.jpg");

        // A single image is still a book of one page.
        let single = detail("world");
        assert_eq!(read_kind(&single).as_deref(), Some("image"));
        let chosen = choose(&Roots::single(root), &single).unwrap();
        assert_eq!((chosen.kind, chosen.pages.len()), (BookKind::Image, 0));
    }

    #[test]
    fn tokens_are_long_and_fresh() {
        let (a, b) = (new_token(), new_token());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }
}
