//! The file type the library shows for a file and an item: "PDF", "CBZ", "CBZ · PDF"
//! (design §9, "File types").
//!
//! A file's type comes from its sniffed media type (the scan reads the first bytes, a
//! `.cbr` that is a ZIP is recorded as a CBZ), so it is what the file really is. When
//! the file name says another known type, that extension is kept as
//! [`FileFormat::named_as`] for a tooltip ("Named .cbr, actually a ZIP comic"). A file
//! whose content was not recognised (`application/octet-stream`) and an online-only
//! file that was never read (no media type) take their type from the extension.
//!
//! An item's types are those of its main and alternative-format files (the preferred
//! one first; extras and supplements are left out unless it has nothing else), each
//! type once. The same rule runs inside SQLite as `archivist_format(media_type, path)`
//! for the "File type" group of "Browse by" ([`FILE_TYPE`]).

use crate::catalog::ItemDetail;
use serde::Serialize;

/// The derived "Browse by" group of file types (not stored, not a folder level).
pub const FILE_TYPE: &str = "filetype";
/// Label of [`FILE_TYPE`].
pub const FILE_TYPE_LABEL: &str = "File type";

/// A file's type as the library shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileFormat {
    /// Short upper-case name: `PDF`, `CBZ`, `JPG`.
    pub format: String,
    /// The file's extension (lower case, without the dot) when it names another known
    /// type than the content: `cbr` for a `.cbr` that is really a ZIP.
    pub named_as: Option<String>,
}

/// Type name for a media type the scan records, if it is one Archivist knows.
pub fn label_for_media(media_type: &str) -> Option<&'static str> {
    Some(match media_type.trim().to_ascii_lowercase().as_str() {
        "application/pdf" => "PDF",
        "application/vnd.comicbook+zip" => "CBZ",
        "application/vnd.comicbook-rar" => "CBR",
        "application/x-cb7" => "CB7",
        "application/epub+zip" => "EPUB",
        "application/zip" => "ZIP",
        "application/vnd.rar" | "application/x-rar-compressed" => "RAR",
        "application/x-7z-compressed" => "7Z",
        "application/x-mobipocket-ebook" => "MOBI",
        "application/vnd.amazon.ebook" => "AZW3",
        "image/vnd.djvu" | "image/x-djvu" => "DJVU",
        "image/jpeg" => "JPG",
        "image/png" => "PNG",
        "image/gif" => "GIF",
        "image/webp" => "WEBP",
        "image/tiff" => "TIFF",
        "image/bmp" => "BMP",
        "image/avif" => "AVIF",
        "image/heif" | "image/heic" => "HEIC",
        "image/jxl" => "JXL",
        "video/x-matroska" => "MKV",
        "video/mp4" => "MP4",
        "video/x-m4v" => "M4V",
        "video/webm" => "WEBM",
        "video/quicktime" => "MOV",
        "video/x-msvideo" => "AVI",
        "video/x-ms-wmv" => "WMV",
        "video/mpeg" => "MPG",
        "video/mp2t" => "TS",
        "video/x-flv" => "FLV",
        "text/plain" => "TXT",
        "text/markdown" => "MD",
        "text/html" | "application/xhtml+xml" => "HTML",
        "application/json" => "JSON",
        "application/xml" | "text/xml" => "XML",
        _ => return None,
    })
}

/// Type name from a file extension (`jpeg` → `JPG`): upper case, 1–5 letters or
/// digits, else `None`.
pub fn label_for_extension(ext: &str) -> Option<String> {
    let ext = ext.trim().to_ascii_lowercase();
    let label = match ext.as_str() {
        "jpg" | "jpeg" | "jpe" => "JPG".to_owned(),
        "tif" | "tiff" => "TIFF".to_owned(),
        "htm" | "html" | "xhtml" => "HTML".to_owned(),
        "heif" | "heic" => "HEIC".to_owned(),
        "djv" | "djvu" => "DJVU".to_owned(),
        "markdown" => "MD".to_owned(),
        _ if (1..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()) => {
            ext.to_ascii_uppercase()
        }
        _ => return None,
    };
    Some(label)
}

/// Extensions whose type is known well enough to call a disagreeing file misnamed.
fn known_extension(ext: &str) -> bool {
    matches!(
        ext,
        "pdf"
            | "cbz"
            | "cbr"
            | "cb7"
            | "epub"
            | "zip"
            | "rar"
            | "7z"
            | "mobi"
            | "azw3"
            | "jpg"
            | "jpeg"
            | "png"
            | "gif"
            | "webp"
            | "tif"
            | "tiff"
    )
}

/// The extension of the last component of a `/`-separated path, lower case.
fn extension(path: &str) -> Option<String> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty()).then(|| ext.to_ascii_lowercase())
}

/// The type of a file with `media_type` (empty when unknown) at `path`.
pub fn format_of(media_type: &str, path: &str) -> Option<FileFormat> {
    let ext = extension(path);
    match label_for_media(media_type) {
        Some(real) => {
            let named_as = ext.filter(|e| {
                known_extension(e) && label_for_extension(e).is_some_and(|named| named != real)
            });
            Some(FileFormat {
                format: real.to_owned(),
                named_as,
            })
        }
        None => ext
            .as_deref()
            .and_then(label_for_extension)
            .map(|format| FileFormat {
                format,
                named_as: None,
            }),
    }
}

/// Just the type name of [`format_of`] (the SQL function `archivist_format`).
pub fn format_label(media_type: &str, path: &str) -> Option<String> {
    format_of(media_type, path).map(|f| f.format)
}

/// Roles whose files stand for the item itself (an alternative format is the same
/// work in another file type).
pub(crate) fn is_item_role(role: &str) -> bool {
    role == "main" || role == "alt-format"
}

/// The item's file types: preferred file first, then its other main and
/// alternative-format files, then online-only files never read; each type once.
/// Superseded content (no location) is left out; extras and supplements count only
/// when the item has no main or alternative file.
pub fn item_formats(detail: &ItemDetail) -> Vec<FileFormat> {
    let live: Vec<_> = detail
        .blobs
        .iter()
        .filter(|b| !b.locations.is_empty())
        .collect();
    let any_item_file = live.iter().any(|b| is_item_role(&b.role));
    let mut blobs: Vec<_> = live
        .into_iter()
        .filter(|b| !any_item_file || is_item_role(&b.role))
        .collect();
    // Stable: the catalog's own order (preferred, then first seen) within each rank.
    blobs.sort_by_key(|b| (!b.preferred, b.role != "main"));
    let mut out: Vec<FileFormat> = Vec::new();
    let mut push = |f: Option<FileFormat>| {
        if let Some(f) = f {
            if !out.iter().any(|o| o.format == f.format) {
                out.push(f);
            }
        }
    };
    for blob in blobs {
        // The name the user sees: a location that is still there, else any.
        let path = blob
            .locations
            .iter()
            .find(|l| l.state != "missing")
            .or(blob.locations.first())
            .map_or("", |l| l.path.as_str());
        push(format_of(&blob.media_type, path));
    }
    for placeholder in &detail.placeholders {
        push(format_of("", &placeholder.path));
    }
    out
}

/// Rows `(item_id, format)` of every item's file types (the SQL twin of
/// [`item_formats`], without its order), for filters and "Browse by" counts.
/// Needs `archivist_format` registered on the connection ([`register_sql`]).
pub(crate) const ITEM_FORMATS_SQL: &str = "
SELECT b.item_id AS item_id,
       archivist_format(b.media_type,
         COALESCE((SELECT min(l.path) FROM locations l
                   WHERE l.hash = b.hash AND l.state <> 'missing'),
                  (SELECT min(l.path) FROM locations l WHERE l.hash = b.hash))) AS format
FROM blobs b
WHERE b.item_id IS NOT NULL
  AND EXISTS (SELECT 1 FROM locations l WHERE l.hash = b.hash)
  AND (b.role IN ('main', 'alt-format')
       OR NOT EXISTS (SELECT 1 FROM blobs o
                      WHERE o.item_id = b.item_id AND o.role IN ('main', 'alt-format')
                        AND EXISTS (SELECT 1 FROM locations l WHERE l.hash = o.hash)))
UNION
SELECT l.item_id, archivist_format('', l.path) FROM locations l WHERE l.item_id IS NOT NULL
";

/// Register `archivist_format(media_type, path)`, and what a video's name says about
/// when it came out: `archivist_year(path)` (movies), `archivist_aired(path)` (daily
/// shows).
pub(crate) fn register_sql(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    use rusqlite::functions::FunctionFlags;
    conn.create_scalar_function(
        "archivist_format",
        2,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let media: Option<String> = ctx.get(0)?;
            let path: Option<String> = ctx.get(1)?;
            Ok(format_label(
                media.as_deref().unwrap_or(""),
                path.as_deref().unwrap_or(""),
            ))
        },
    )?;
    conn.create_scalar_function(
        "archivist_year",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let path: Option<String> = ctx.get(0)?;
            Ok(path.and_then(|p| crate::video::release_year(&p)))
        },
    )?;
    conn.create_scalar_function(
        "archivist_aired",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let path: Option<String> = ctx.get(0)?;
            Ok(path.and_then(|p| crate::video::air_date(&p)))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(format: &str, named_as: Option<&str>) -> Option<FileFormat> {
        Some(FileFormat {
            format: format.into(),
            named_as: named_as.map(str::to_owned),
        })
    }

    #[test]
    fn the_real_type_wins_and_a_misnamed_file_says_so() {
        assert_eq!(format_of("application/pdf", "a/b.pdf"), f("PDF", None));
        assert_eq!(
            format_of("application/vnd.comicbook+zip", "Saga v01.cbz"),
            f("CBZ", None)
        );
        assert_eq!(
            format_of("application/vnd.comicbook+zip", "Saga v01.cbr"),
            f("CBZ", Some("cbr"))
        );
        assert_eq!(
            format_of("application/vnd.comicbook-rar", "x/Saga.CBZ"),
            f("CBR", Some("cbz"))
        );
        assert_eq!(format_of("application/x-cb7", "s.cb7"), f("CB7", None));
        assert_eq!(format_of("image/jpeg", "p.jpeg"), f("JPG", None));
        assert_eq!(format_of("image/jpeg", "p.png"), f("JPG", Some("png")));
        assert_eq!(format_of("application/zip", "a.pdf"), f("ZIP", Some("pdf")));
        assert_eq!(format_of("application/epub+zip", "b.epub"), f("EPUB", None));
        // An unknown extension is not "misnamed".
        assert_eq!(format_of("application/pdf", "scan.bin"), f("PDF", None));
        assert_eq!(format_of("application/pdf", "noext"), f("PDF", None));
    }

    #[test]
    fn unknown_content_and_placeholders_use_the_extension() {
        assert_eq!(
            format_of("application/octet-stream", "a.xyz"),
            f("XYZ", None)
        );
        assert_eq!(format_of("", "cloud/Saga v02.cbr"), f("CBR", None));
        assert_eq!(format_of("", "pic.JPEG"), f("JPG", None));
        assert_eq!(format_of("", "noext"), None);
        assert_eq!(format_of("", ".hidden"), None);
        assert_eq!(format_of("", "a.toolongext"), None);
        assert_eq!(format_of("", "a.t-t"), None);
    }

    #[test]
    fn sql_function_matches() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        register_sql(&conn).unwrap();
        let label: Option<String> = conn
            .query_row(
                "SELECT archivist_format('application/vnd.comicbook+zip', 'a.cbr')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(label.as_deref(), Some("CBZ"));
        let none: Option<String> = conn
            .query_row("SELECT archivist_format(NULL, NULL)", [], |r| r.get(0))
            .unwrap();
        assert_eq!(none, None);
    }
}
