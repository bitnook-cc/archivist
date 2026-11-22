//! `--info`: what Archivist extracts from a PDF (design §6.1), read with PDFium in this
//! crash-isolated process instead of a PDF parser in the app (review X2, X3).
//!
//! One JSON line on stdout:
//! `{"ok":true,"pages":N,"title":…,"author":…,"subject":…,"keywords":…,"creator":…,
//! "producer":…,"text":…}`. Absent or empty fields are left out; `text` (the text of
//! the first `--text-pages` pages, at most `--text-chars` characters) only when
//! `--text-chars` is above 0. A document that cannot be opened ends with the one-shot
//! exit codes (4 password, 5 unreadable, 6 too large); a document without pages
//! answers `"pages":0`.

use crate::{exit, Fail};
use pdfium_render::prelude::*;
use std::io::Write;

/// Longest metadata value passed on (characters).
const MAX_FIELD: usize = 4096;
/// Most characters of text given out.
pub const MAX_TEXT_CHARS: usize = 100_000;

const FIELDS: &[(PdfDocumentMetadataTagType, &str)] = &[
    (PdfDocumentMetadataTagType::Title, "title"),
    (PdfDocumentMetadataTagType::Author, "author"),
    (PdfDocumentMetadataTagType::Subject, "subject"),
    (PdfDocumentMetadataTagType::Keywords, "keywords"),
    (PdfDocumentMetadataTagType::Creator, "creator"),
    (PdfDocumentMetadataTagType::Producer, "producer"),
];

/// Clean a metadata value: no control characters, at most [`MAX_FIELD`] characters,
/// trimmed.
fn clean(value: &str) -> String {
    let value: String = value
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_FIELD)
        .collect();
    value.trim().to_owned()
}

pub fn run(document: &PdfDocument, text_pages: u32, text_chars: usize) -> Result<(), Fail> {
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), true.into());
    let pages = document.pages();
    out.insert("pages".into(), pages.len().max(0).into());
    let metadata = document.metadata();
    for (tag, key) in FIELDS {
        let Some(value) = metadata.get(*tag) else {
            continue;
        };
        let value = clean(value.value());
        if !value.is_empty() {
            out.insert((*key).into(), value.into());
        }
    }
    let text_chars = text_chars.min(MAX_TEXT_CHARS);
    if text_chars > 0 {
        let mut text = String::new();
        let count = i32::try_from(text_pages)
            .unwrap_or(i32::MAX)
            .min(pages.len());
        for i in 0..count {
            if text.chars().count() >= text_chars {
                break;
            }
            let Ok(page) = pages.get(i) else { continue };
            let Ok(page_text) = page.text() else { continue };
            text.push_str(&page_text.all());
            text.push('\n');
        }
        let text: String = text.chars().take(text_chars).collect();
        out.insert("text".into(), text.into());
    }
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let written = serde_json::to_writer(&mut lock, &serde_json::Value::Object(out))
        .map_err(std::io::Error::other)
        .and_then(|()| lock.write_all(b"\n"))
        .and_then(|()| lock.flush());
    written.map_err(|e| Fail(exit::ERROR, format!("cannot write the answer: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_cleaned_and_capped() {
        assert_eq!(clean("  Saga\u{0}\n v1 "), "Saga v1");
        assert_eq!(clean(&"x".repeat(10_000)).len(), MAX_FIELD);
    }
}
