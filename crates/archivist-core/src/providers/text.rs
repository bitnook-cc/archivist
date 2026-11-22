//! A cheap text excerpt for providers that ask for one (`send.text_chars`): the first
//! pages of a PDF (read by PDFium in the PDF helper process, never parsed here), or the
//! start of a plain text file. Other formats give none; providers then work from the
//! file name and metadata.

use crate::thumbs::render::{self, InfoOutcome, RenderConfig};
use std::{io::Read, path::Path};

/// PDF pages read for an excerpt.
const PDF_PAGES: u32 = 3;

/// Up to `chars` characters of `path`'s text, whitespace collapsed; `None` when there
/// is none or it cannot be read (a PDF without the PDF helper, `renderer`).
pub(crate) fn excerpt(
    path: &Path,
    media_type: &str,
    chars: usize,
    renderer: Option<&RenderConfig>,
) -> Option<String> {
    if chars == 0 {
        return None;
    }
    // Never download an evicted file for an excerpt (review C13).
    crate::cloud::ensure_local(path).ok()?;
    let raw = match media_type {
        "application/pdf" => pdf_text(path, chars, renderer?)?,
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

fn pdf_text(path: &Path, chars: usize, renderer: &RenderConfig) -> Option<String> {
    if std::fs::metadata(path).ok()?.len() > renderer.max_bytes() {
        return None;
    }
    // Some slack for the whitespace collapsed above.
    match render::info(renderer, path, PDF_PAGES, chars.saturating_mul(2)) {
        InfoOutcome::Details(details) => details.text,
        InfoOutcome::Declined(message)
        | InfoOutcome::Crashed(message)
        | InfoOutcome::TimedOut(message)
        | InfoOutcome::Unavailable(message) => {
            tracing::debug!(path = %path.display(), %message, "no text excerpt");
            None
        }
    }
}
