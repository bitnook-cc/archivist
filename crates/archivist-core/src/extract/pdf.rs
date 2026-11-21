//! PDF document information dictionary and page count (via `lopdf`).
//!
//! lopdf parses the whole file, so very large PDFs are skipped and page content
//! streams are dropped while loading to keep memory and time bounded. Any parser
//! error or panic yields no signals. Deeply nested files are refused before lopdf sees
//! them, and lopdf runs on a big stack ([`super::pdfsafe`]).

use super::{Signal, SOURCE_PDFINFO};
use lopdf::{Document, Object};
use std::path::Path;

/// PDFs larger than this are not opened for metadata (lopdf reads the whole file into
/// memory; see also `extract::PDF_BUDGET_BYTES`).
pub(crate) const MAX_PDF_BYTES: u64 = 200 * 1024 * 1024;

/// Info dictionary entries we read: (PDF key, signal key, confidence).
const FIELDS: &[(&[u8], &str, f64)] = &[
    (b"Title", "title", 0.6),
    (b"Author", "author", 0.6),
    (b"Subject", "subject", 0.5),
    (b"Keywords", "keywords", 0.5),
    (b"Producer", "producer", 0.3),
    (b"Creator", "creator", 0.3),
];

/// Drop stream objects other than object streams while loading: page contents,
/// images and fonts are not needed for the info dictionary and page tree.
fn drop_streams(id: (u32, u16), object: &mut Object) -> Option<((u32, u16), Object)> {
    super::pdfsafe::guard_object_stream(object);
    if let Object::Stream(stream) = object {
        if !stream.dict.has_type(b"ObjStm") && !stream.dict.has_type(b"XRef") {
            *object = Object::Null;
        }
    }
    // lopdf keeps the mutated object for top-level objects but uses the returned copy for
    // objects inside object streams (which never are streams themselves).
    Some((id, object.clone()))
}

pub(crate) fn extract(path: &Path) -> Result<Vec<Signal>, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_PDF_BYTES {
        return Err(format!("skipped: larger than {MAX_PDF_BYTES} bytes"));
    }
    // Nesting pre-scan, then lopdf on a big stack (see `pdfsafe`).
    super::pdfsafe::on_big_stack(|| {
        let doc = super::pdfsafe::load_filtered(path, drop_streams).map_err(|e| e.to_string())?;
        Ok(signals_from(&doc))
    })?
}

pub(crate) fn signals_from(doc: &Document) -> Vec<Signal> {
    let mut signals = Vec::new();
    // Encrypted files that lopdf could not open with the empty password stay opaque.
    if doc.trailer.get(b"Encrypt").is_ok() && doc.authenticate_password("").is_err() {
        return signals;
    }
    let info = doc.trailer.get(b"Info").ok().and_then(|obj| match obj {
        Object::Reference(id) => doc.get_dictionary(*id).ok(),
        Object::Dictionary(dict) => Some(dict),
        _ => None,
    });
    if let Some(info) = info {
        for (key, signal_key, confidence) in FIELDS {
            let Ok(object) = info.get(key) else { continue };
            let object = match object {
                Object::Reference(id) => match doc.get_object(*id) {
                    Ok(o) => o,
                    Err(_) => continue,
                },
                o => o,
            };
            let Ok(text) = lopdf::decode_text_string(object) else {
                continue;
            };
            let text: String = text.chars().filter(|c| !c.is_control()).collect();
            let text = text.trim();
            if !text.is_empty() && !is_junk_title(text) {
                signals.push(Signal::new(SOURCE_PDFINFO, signal_key, text, *confidence));
            }
        }
    }
    let pages = doc.get_pages().len();
    if pages > 0 {
        signals.push(Signal::new(
            SOURCE_PDFINFO,
            "page_count",
            &pages.to_string(),
            1.0,
        ));
    }
    signals
}

/// Titles that authoring tools put in by default and that say nothing.
fn is_junk_title(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower == "untitled"
        || lower.starts_with("microsoft word")
        || lower.ends_with(".indd")
        || lower.ends_with(".doc")
        || lower.ends_with(".docx")
        || lower.ends_with(".qxd")
        || lower == "pdf"
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Stream};

    #[test]
    fn pdfs_over_the_in_process_cap_are_skipped_for_metadata() {
        // The reader and covers take PDFs up to 4 GiB (PDFium, out of process); lopdf
        // here still stops at 200 MB, before reading anything.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.pdf");
        std::fs::write(&path, tiny_pdf("Big", "Someone")).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_PDF_BYTES + 1)
            .unwrap();
        let err = extract(&path).unwrap_err();
        assert!(err.starts_with("skipped: larger than"), "{err}");
        const { assert!(MAX_PDF_BYTES < crate::thumbs::render::MAX_RENDER_PDF_BYTES) };
    }

    /// A one-page PDF with an info dictionary.
    pub(crate) fn tiny_pdf(title: &str, author: &str) -> Vec<u8> {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let content_id = doc.add_object(Stream::new(dictionary! {}, b"BT ET".to_vec()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog_id);
        let info_id = doc.add_object(dictionary! {
            "Title" => Object::string_literal(title),
            "Author" => Object::string_literal(author),
            "Producer" => Object::string_literal("Test"),
        });
        doc.trailer.set("Info", info_id);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    #[test]
    fn reads_info_and_page_count() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.pdf");
        std::fs::write(&path, tiny_pdf("Player's Handbook", "Wizards of the Coast")).unwrap();
        let signals = extract(&path).unwrap();
        let get = |key: &str| {
            signals
                .iter()
                .find(|s| s.key == key)
                .map(|s| s.value.clone())
        };
        assert_eq!(get("title").as_deref(), Some("Player's Handbook"));
        assert_eq!(get("author").as_deref(), Some("Wizards of the Coast"));
        assert_eq!(get("page_count").as_deref(), Some("1"));
    }

    #[test]
    fn garbage_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.pdf");
        std::fs::write(&path, b"%PDF-1.4 not really").unwrap();
        assert!(extract(&path).is_err());
    }
}
