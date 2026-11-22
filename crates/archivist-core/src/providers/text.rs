//! A cheap text excerpt for providers that ask for one (`send.text_chars`): the first
//! pages of a PDF (via lopdf), or the start of a plain text file. Other formats give
//! none; providers then work from the file name and metadata.

use std::{
    io::Read,
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
};

/// PDF pages read for an excerpt.
const PDF_PAGES: u32 = 3;

/// Up to `chars` characters of `path`'s text, whitespace collapsed; `None` when there
/// is none or it cannot be read.
pub(crate) fn excerpt(path: &Path, media_type: &str, chars: usize) -> Option<String> {
    if chars == 0 {
        return None;
    }
    // Never download an evicted file for an excerpt (review C13).
    crate::cloud::ensure_local(path).ok()?;
    let raw = match media_type {
        "application/pdf" => pdf_text(path)?,
        "text/plain" | "text/markdown" => {
            let mut bytes = Vec::new();
            crate::cloud::open_local(path)
                .ok()?
                .take(chars as u64 * 4)
                .read_to_end(&mut bytes)
                .ok()?;
            String::from_utf8_lossy(&bytes).into_owned()
        }
        _ => return None,
    };
    let flat: String = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(chars)
        .collect();
    (!flat.is_empty()).then_some(flat)
}

fn pdf_text(path: &Path) -> Option<String> {
    let size = std::fs::metadata(path).ok()?.len();
    if size > crate::extract::MAX_PDF_BYTES {
        return None;
    }
    use crate::extract::pdfsafe;
    // Nesting pre-scan of the file and of the page contents, lopdf on a big stack.
    pdfsafe::on_big_stack(|| {
        catch_unwind(AssertUnwindSafe(|| {
            let doc = pdfsafe::load_filtered(path, pdfsafe::keep_all).ok()?;
            let pages: Vec<u32> = doc
                .get_pages()
                .keys()
                .copied()
                .take(PDF_PAGES as usize)
                .collect();
            if pages.is_empty() {
                return None;
            }
            for id in doc.get_pages().values().take(PDF_PAGES as usize) {
                if let Ok(content) = doc.get_page_content(*id) {
                    pdfsafe::check_bytes(&content, pdfsafe::Mode::Content).ok()?;
                }
            }
            doc.extract_text(&pages).ok()
        }))
        .ok()
        .flatten()
    })
    .ok()
    .flatten()
}
