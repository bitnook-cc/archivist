//! The in-app reader's file side (design §9.1): pages of comic archives, image files
//! and folders of images ([`comic`]), PDF pages drawn by the `archivist-render` helper in its
//! long-lived `--serve` mode ([`pdf`]), and the files inside EPUBs, handed one at a time
//! to the webview's EPUB renderer ([`epub_entries`], [`epub_entry`]).
//!
//! Everything here is bounded like the cover readers: the same per-entry size limit,
//! a byte budget for what is being decoded at once ([`BUDGET`]), a memory cap on the
//! pages kept per open book, and PDFs never parsed in this process.

pub mod cache;
pub mod comic;
pub mod pdf;

pub use comic::ComicBook;
pub use pdf::{OutlineItem, PageFind, PageMatch, PdfBook, PdfInfo, RenderedPage};

use std::path::Path;

/// What kind of reader a file opens in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BookKind {
    /// A comic archive (CBZ, CBR, CB7, or another ZIP / RAR / 7z of images).
    Comic,
    /// A single image file: a book of one page.
    Image,
    Pdf,
    Epub,
}

impl BookKind {
    /// The reader for the file at `path` with `media_type`, or `None` (not readable here).
    pub fn of(path: &Path, media_type: &str) -> Option<BookKind> {
        use crate::thumbs::cover::{kind, Kind};
        match kind(path, media_type) {
            Kind::ImageArchive => Some(BookKind::Comic),
            Kind::Image => Some(BookKind::Image),
            Kind::Pdf => Some(BookKind::Pdf),
            Kind::Epub => Some(BookKind::Epub),
            Kind::Video | Kind::Unsupported => None,
        }
    }
}

/// Bytes being read or decoded for the reader at once: the one process-wide budget
/// shared with extraction and thumbnails. Pages kept for later are bounded per book instead
/// ([`cache::PageCache`]).
pub(crate) use crate::extract::BUDGET;

/// Largest single file inside an EPUB handed to the webview (a chapter, a picture, a
/// font): the cover readers' per-entry limit. The book itself has no size limit, since
/// it is never read whole.
pub const MAX_EPUB_ENTRY_BYTES: u64 = crate::thumbs::cover::MAX_ENTRY_BYTES;

/// One file inside an EPUB.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct EpubEntry {
    /// `/`-separated, as the book's own references name it.
    pub name: String,
    /// Uncompressed size, as the archive states it.
    pub size: u64,
}

/// Why a page (or a book) cannot be shown.
#[derive(Debug, thiserror::Error)]
pub enum ReaderError {
    /// The book has no such page.
    #[error("there is no page {0}")]
    OutOfRange(usize),
    /// The file could not be read: gone, locked, offline.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The content is damaged, encrypted or not supported.
    #[error("{0}")]
    Unreadable(String),
    /// Larger than the reader takes (a PDF over
    /// [`crate::thumbs::render::MAX_RENDER_PDF_BYTES`]).
    #[error("the document is too large")]
    TooLarge,
    /// The PDF helper crashed or ran out of time on this page.
    #[error("{0}")]
    Crashed(String),
    /// PDF pages cannot be drawn on this computer (no helper or PDFium).
    #[error("{0}")]
    Unavailable(String),
}

impl From<crate::extract::ReadError> for ReaderError {
    fn from(e: crate::extract::ReadError) -> ReaderError {
        match e {
            crate::extract::ReadError::Io(e) => ReaderError::Io(e),
            crate::extract::ReadError::Bad(message) => ReaderError::Unreadable(message),
        }
    }
}

/// The files inside the EPUB at `path`, for the webview's renderer, which asks for them
/// one at a time ([`epub_entry`]) and lays the book out itself, inside a locked-down
/// frame. Only the ZIP's directory is read, with its limits
/// ([`crate::extract::open_zip_file`]). Refused when the file is not a ZIP.
pub fn epub_entries(path: &Path) -> Result<Vec<EpubEntry>, ReaderError> {
    use crate::extract::archive::{list, sniff, Container};
    if sniff(path)? != Some(Container::Zip) {
        return Err(ReaderError::Unreadable("not an EPUB (ZIP) file".into()));
    }
    Ok(list(path, Container::Zip)?
        .into_iter()
        .map(|e| EpubEntry {
            name: e.name,
            size: e.size,
        })
        .collect())
}

/// The bytes of the file `name` inside the EPUB at `path`: at most
/// [`MAX_EPUB_ENTRY_BYTES`], read within the shared [`BUDGET`].
pub fn epub_entry(path: &Path, name: &str) -> Result<Vec<u8>, ReaderError> {
    use crate::extract::archive::{read, sniff, Container};
    if sniff(path)? != Some(Container::Zip) {
        return Err(ReaderError::Unreadable("not an EPUB (ZIP) file".into()));
    }
    let (bytes, _permit) = read(
        path,
        Container::Zip,
        name,
        MAX_EPUB_ENTRY_BYTES,
        Some(&BUDGET),
    )?;
    Ok(bytes)
}

/// The media type of an image page, from its name or else its first bytes.
pub fn image_mime(name: &str, bytes: &[u8]) -> &'static str {
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or_default();
    match ext {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => match infer::get(bytes).map(|t| t.mime_type()) {
            Some("image/png") => "image/png",
            Some("image/gif") => "image/gif",
            Some("image/webp") => "image/webp",
            _ => "image/jpeg",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_follow_the_cover_rules() {
        let k = |name: &str, media: &str| BookKind::of(Path::new(name), media);
        assert_eq!(
            k("a.cbz", "application/vnd.comicbook+zip"),
            Some(BookKind::Comic)
        );
        assert_eq!(
            k("a.cbr", "application/vnd.comicbook-rar"),
            Some(BookKind::Comic)
        );
        assert_eq!(k("a.cb7", "application/x-cb7"), Some(BookKind::Comic));
        assert_eq!(k("a.pdf", "application/pdf"), Some(BookKind::Pdf));
        assert_eq!(k("a.epub", "application/epub+zip"), Some(BookKind::Epub));
        assert_eq!(k("map.png", "image/png"), Some(BookKind::Image));
        assert_eq!(k("notes.txt", "text/plain"), None);
    }

    #[test]
    fn epubs_are_read_one_entry_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("a.epub");
        std::fs::write(
            &good,
            crate::thumbs::test_images::zip_bytes(&[
                ("mimetype", b"application/epub+zip"),
                ("OEBPS/ch1.xhtml", b"<html>one</html>"),
            ]),
        )
        .unwrap();
        let names: Vec<_> = epub_entries(&good)
            .unwrap()
            .into_iter()
            .map(|e| (e.name, e.size))
            .collect();
        assert_eq!(
            names,
            [("mimetype".into(), 20), ("OEBPS/ch1.xhtml".into(), 16)]
        );
        assert_eq!(
            epub_entry(&good, "OEBPS/ch1.xhtml").unwrap(),
            b"<html>one</html>"
        );
        assert!(matches!(
            epub_entry(&good, "OEBPS/none.xhtml"),
            Err(ReaderError::Unreadable(_))
        ));

        let bad = dir.path().join("b.epub");
        std::fs::write(&bad, b"<html>").unwrap();
        assert!(matches!(
            epub_entries(&bad),
            Err(ReaderError::Unreadable(_))
        ));
        assert!(matches!(
            epub_entry(&bad, "mimetype"),
            Err(ReaderError::Unreadable(_))
        ));
        assert!(matches!(
            epub_entries(&dir.path().join("gone.epub")),
            Err(ReaderError::Io(_))
        ));
    }

    #[test]
    fn an_epub_entry_over_the_cap_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.epub");
        let big = vec![b'a'; (MAX_EPUB_ENTRY_BYTES + 1) as usize];
        std::fs::write(
            &path,
            crate::thumbs::test_images::zip_bytes(&[("OEBPS/big.xhtml", &big)]),
        )
        .unwrap();
        assert!(matches!(
            epub_entry(&path, "OEBPS/big.xhtml"),
            Err(ReaderError::Unreadable(_))
        ));
    }

    #[test]
    fn page_types() {
        assert_eq!(image_mime("p/01.JPG", b""), "image/jpeg");
        assert_eq!(image_mime("p/01.webp", b""), "image/webp");
        assert_eq!(image_mime("p/01", b"\x89PNG\r\n\x1a\n0000"), "image/png");
    }
}
