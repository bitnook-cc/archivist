//! PDF document information and page count, read by PDFium in the `archivist-render`
//! helper process (`--info`, [`crate::thumbs::render::info`]).
//!
//! No PDF is parsed in this process: the PDF parser that used to run here (lopdf)
//! allocated what a crafted cross-reference stream asked for (a terabyte from a few
//! hundred bytes), inflated object streams without a bound and recursed without limit,
//! and any of those aborted the app (review X2, X3). The helper has PDFium's lazy,
//! seekable reading (no size cap below the render cap of 4 GiB), a watchdog, and a
//! crash only ends the helper.

use super::{Signal, SOURCE_PDFINFO};
use crate::thumbs::render::{self, InfoOutcome, PdfDetails, RenderConfig};
use std::{path::Path, sync::atomic::AtomicBool};

/// Why a PDF has no details.
#[derive(Debug)]
pub(crate) struct NoDetails {
    pub message: String,
    /// Try again next time (the helper ran out of time or could not run) instead of
    /// recording the file as having no details.
    pub retry: bool,
}

/// The content signals of the PDF at `path`. Once `cancel` is set the helper is stopped
/// (or never started) and the file is left for next time (`retry`).
pub(crate) fn extract(
    config: &RenderConfig,
    path: &Path,
    cancel: &AtomicBool,
) -> Result<Vec<Signal>, NoDetails> {
    let size = std::fs::metadata(path)
        .map_err(|e| NoDetails {
            message: e.to_string(),
            retry: true,
        })?
        .len();
    if size > config.max_bytes() {
        return Err(NoDetails {
            message: format!("skipped: larger than {} bytes", config.max_bytes()),
            retry: false,
        });
    }
    let fail = |message: String, retry: bool| Err(NoDetails { message, retry });
    match render::info_until(config, path, 0, 0, Some(cancel)) {
        InfoOutcome::Details(details) => Ok(signals_from(&details)),
        InfoOutcome::Declined(message) => fail(message, false),
        InfoOutcome::Crashed(message) => fail(format!("the PDF helper failed: {message}"), false),
        InfoOutcome::TimedOut(message) => fail(message, true),
        InfoOutcome::Unavailable(message) => fail(message, true),
    }
}

pub(crate) fn signals_from(details: &PdfDetails) -> Vec<Signal> {
    let fields: [(&Option<String>, &str, f64); 6] = [
        (&details.title, "title", 0.6),
        (&details.author, "author", 0.6),
        (&details.subject, "subject", 0.5),
        (&details.keywords, "keywords", 0.5),
        (&details.producer, "producer", 0.3),
        (&details.creator, "creator", 0.3),
    ];
    let mut signals = Vec::new();
    for (value, key, confidence) in fields {
        let Some(text) = value else { continue };
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        let text = text.trim();
        if !text.is_empty() && !is_junk_title(text) {
            signals.push(Signal::new(SOURCE_PDFINFO, key, text, confidence));
        }
    }
    if details.pages > 0 {
        signals.push(Signal::new(
            SOURCE_PDFINFO,
            "page_count",
            &details.pages.to_string(),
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

    #[test]
    fn details_become_signals() {
        let details = PdfDetails {
            pages: 3,
            title: Some(" Player's Handbook\u{7} ".into()),
            author: Some("Wizards of the Coast".into()),
            creator: Some("Microsoft Word - draft.docx".into()),
            producer: Some(String::new()),
            ..PdfDetails::default()
        };
        let signals = signals_from(&details);
        let get = |key: &str| {
            signals
                .iter()
                .find(|s| s.key == key)
                .map(|s| s.value.as_str())
        };
        assert_eq!(get("title"), Some("Player's Handbook"));
        assert_eq!(get("author"), Some("Wizards of the Coast"));
        assert_eq!(get("page_count"), Some("3"));
        assert_eq!(get("creator"), None, "junk");
        assert_eq!(get("producer"), None, "empty");
        assert!(signals_from(&PdfDetails::default()).is_empty());
    }

    #[test]
    fn a_missing_helper_means_try_again_later() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.pdf");
        std::fs::write(&path, b"%PDF-1.4").unwrap();
        let config = RenderConfig::new(dir.path().join("nope"), dir.path().join("lib"));
        let err = extract(&config, &path, &AtomicBool::new(false)).unwrap_err();
        assert!(err.retry, "{err:?}");
        let small = config.with_max_bytes(2);
        let err = extract(&small, &path, &AtomicBool::new(false)).unwrap_err();
        assert!(!err.retry && err.message.starts_with("skipped"), "{err:?}");
    }
}
