//! The in-app reader (design §9.1): open books, their pages through the
//! `archivist-page` URI scheme, reading progress and status.
//!
//! `reader_open` picks the item's readable file and opens it (a comic or image is
//! listed, a PDF gets its own `archivist-render --serve` helper, an EPUB only its path)
//! under a fresh token: 128 random bits, known only to the webview that asked. Pages
//! are then served as `archivist-page://localhost/<token>/<n>` (Windows:
//! `http://archivist-page.localhost/<token>/<n>`; PDFs take `?w=<pixels>`; an EPUB is
//! `<token>/book`). A request can only reach the book its token names, and the token
//! dies with `reader_close`, when another book pushes the oldest out
//! ([`MAX_BOOKS`], [`MAX_PDFS`]) and when the library closes. Nothing else of the
//! filesystem is reachable this way.
//!
//! Progress is written through the library's writer; while a scan or Organize holds it,
//! changes wait in [`crate::state::OpenLibrary`] and are written once it is free (at
//! the latest when the library closes).

use crate::{
    dto::{ItemSummary, ReaderBook, ReaderState},
    files, items,
    state::{lock, AppState},
};
use archivist_core::{
    catalog::{reading, ItemDetail, ReadingUpdate},
    reader::{BookKind, ComicBook, PdfBook, ReaderError},
    Catalog, ContentHash,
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
/// Books open at once (the oldest is closed when another opens).
pub const MAX_BOOKS: usize = 4;
/// PDFs open at once: each has a helper process.
pub const MAX_PDFS: usize = 2;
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
    pub book: Book,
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
}

fn is_present(state: &str) -> bool {
    state == "present"
}

/// The item's file the reader opens: the preferred one if it can be read, else a main
/// one, else any readable one. `Err` says why there is none.
fn choose(root: &Path, detail: &ItemDetail) -> Result<Chosen, String> {
    let mut blobs: Vec<_> = detail.blobs.iter().collect();
    blobs.sort_by_key(|b| (!b.preferred, b.role != "main"));
    let mut offline = false;
    for blob in blobs {
        for loc in &blob.locations {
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
                });
            }
        }
    }
    if offline || detail.item.online_only {
        return Err(OFFLINE.into());
    }
    if detail
        .blobs
        .iter()
        .any(|b| b.locations.iter().any(|l| l.state == "missing"))
    {
        return Err("That file can't be found. It may have been moved or deleted.".into());
    }
    Err(NOT_READABLE.into())
}

/// The kind of reader an item opens in (`comic`, `image`, `pdf`, `epub`), if any of
/// its files (present or online-only) can be read in the app.
pub fn read_kind(detail: &ItemDetail) -> Option<String> {
    let mut blobs: Vec<_> = detail.blobs.iter().collect();
    blobs.sort_by_key(|b| (!b.preferred, b.role != "main"));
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
/// library (the deepest node), else the item itself.
fn series_key(detail: &ItemDetail) -> String {
    match detail.item.leaf_node {
        Some(node) => format!("node:{node}"),
        None => format!("item:{}", detail.item.uid),
    }
}

fn reader_err(e: ReaderError) -> String {
    match e {
        ReaderError::Io(e) if e.kind() == std::io::ErrorKind::NotFound => {
            "That file can't be found. It may have been moved or deleted.".into()
        }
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
    let (root, detail, chosen) = state.with(|open| {
        let detail = open
            .read()
            .item_get(uid)
            .map_err(items::db_err)?
            .ok_or("This item no longer exists. Try refreshing the list.")?;
        let chosen = choose(&open.root, &detail)?;
        Ok((open.root.clone(), detail, chosen))
    })?;
    let book = match chosen.kind {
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
            // Checked now, so a book that can't be shown says so before the reader opens.
            let size = std::fs::metadata(&chosen.abs)
                .map_err(|e| reader_err(e.into()))?
                .len();
            if size > archivist_core::reader::MAX_EPUB_BYTES {
                return Err(reader_err(ReaderError::Unreadable(
                    "the book is too large".into(),
                )));
            }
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
    let series = series_key(&detail);
    let token = new_token();
    let session = Session {
        uid: detail.item.uid.clone(),
        hash: chosen.hash,
        series: series.clone(),
        book,
        path: Mutex::new(chosen.abs.clone()),
        used: Mutex::new(Instant::now()),
    };
    state.with(|open| {
        if open.root != root {
            return Err(CLOSED.into());
        }
        let uid = detail.item.uid.clone();
        let progress = open.reading_progress(&uid);
        let rtl = open.reading_pref(&format!("rtl:{series}")).as_deref() == Some("1");
        let reading = open.reading_write(crate::state::ReadingOp::Opened(uid.clone()));
        open.books.insert(token.clone(), session);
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

/// The reader moved to `update`; returns the reading status.
pub fn progress(
    state: &AppState,
    token: &str,
    update: ReadingUpdate,
) -> Result<ReaderState, String> {
    state.with(|open| {
        let session = open.books.get(token).ok_or(CLOSED)?;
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

/// The file of `session`, found again after it moved (Organize ran meanwhile).
fn relocate<R: Runtime>(app: &AppHandle<R>, session: &Session) -> bool {
    let found = app.state::<AppState>().with(|open| {
        let detail = open
            .read()
            .item_get(&session.uid)
            .map_err(items::db_err)?
            .ok_or("gone")?;
        let path = detail
            .blobs
            .iter()
            .filter(|b| b.hash == session.hash)
            .flat_map(|b| b.locations.iter())
            .filter(|l| is_present(&l.state))
            .find_map(|l| files::resolve(&open.root, &l.disk_path).ok())
            .ok_or("gone")?;
        Ok(path)
    });
    match found {
        Ok(path) => {
            session.book.relocate(&path);
            *lock(&session.path) = path;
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

fn serve_once(
    session: &Session,
    page: &str,
    width: Option<u32>,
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
        Book::Epub(path) => {
            if page != "book" {
                return Err(ReaderError::OutOfRange(0));
            }
            let path = lock(path).clone();
            let data = archivist_core::reader::epub_bytes(&path)?;
            Ok(bytes("application/epub+zip", data))
        }
    }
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
    let Ok(session) = session else {
        return plain(StatusCode::NOT_FOUND, CLOSED);
    };
    let mut outcome = serve_once(&session, &page, width);
    if may_have_moved(&outcome, &session) && relocate(app, &session) {
        outcome = serve_once(&session, &page, width);
    }
    match outcome {
        Ok(response) => response,
        Err(ReaderError::OutOfRange(_)) => plain(StatusCode::NOT_FOUND, "No such page."),
        Err(ReaderError::Crashed(why)) => {
            eprintln!("archivist: reader page {page} not drawn: {why}");
            plain(
                StatusCode::INTERNAL_SERVER_ERROR,
                "This page couldn't be shown.",
            )
        }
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
    fn tokens_are_long_and_fresh() {
        let (a, b) = (new_token(), new_token());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }
}
