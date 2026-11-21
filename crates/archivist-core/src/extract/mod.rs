//! Signal extraction (design §6.1): evidence about each blob from its folder path, its
//! file name and embedded metadata (ComicInfo.xml, EPUB OPF, PDF info).
//!
//! Signals live in the `signals` table. Content-derived signals are extracted once per
//! hash (and extractor version, see [`CONTENT_VERSION`]); path and filename signals are
//! recomputed whenever the blob's location changes. Every extractor is best-effort:
//! failures produce no signals and a debug log line, never an analysis error.

mod comicinfo;
mod epub;
pub mod filename;
mod pdf;
pub(crate) mod xml;

pub use filename::{parse_filename, ParsedName};
pub(crate) use pdf::MAX_PDF_BYTES;

use crate::{
    analyze::{AnalysisPhase, AnalysisProgress, AnalysisSink},
    catalog::Catalog,
    hash::ContentHash,
    Result,
};
use rayon::prelude::*;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::{
    fs::File,
    io::Read,
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

/// Bump when content extractors change so cached content signals are re-extracted.
pub const CONTENT_VERSION: i64 = 1;
/// Bump when path/filename parsing changes so those signals are recomputed.
pub const PATH_VERSION: i64 = 2;

pub const SOURCE_PATH: &str = "path";
pub const SOURCE_FILENAME: &str = "filename";
pub const SOURCE_COMICINFO: &str = "comicinfo";
pub const SOURCE_OPF: &str = "opf";
pub const SOURCE_PDFINFO: &str = "pdfinfo";
pub const SOURCE_USER: &str = "user";

/// Sources derived from file content (cached by hash).
const CONTENT_SOURCES: &str = "'comicinfo', 'opf', 'pdfinfo'";
/// Blobs whose content is extracted per committed batch.
const BATCH: usize = 64;
/// Bytes of PDFs loaded at the same time across all threads (lopdf reads whole files):
/// peak memory stays near this instead of cores × file size. A larger file waits until
/// it can load alone.
pub(crate) const PDF_BUDGET_BYTES: u64 = 256 * 1024 * 1024;
/// Largest metadata file read out of an archive.
const MAX_ENTRY_BYTES: u64 = 4 * 1024 * 1024;

/// One piece of evidence about a blob.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Signal {
    /// `path` | `filename` | `comicinfo` | `opf` | `pdfinfo` | `user` | `provider:<id>`.
    pub source: String,
    /// `series`, `publisher`, `volume`, `edition`, …
    pub key: String,
    pub value: String,
    pub confidence: f64,
}

impl Signal {
    pub fn new(source: &str, key: &str, value: &str, confidence: f64) -> Signal {
        Signal {
            source: source.to_owned(),
            key: key.to_owned(),
            value: value.to_owned(),
            confidence,
        }
    }
}

/// Signals from a blob's relative path (`dir`) and its file name.
pub fn path_signals(rel: &str) -> Vec<Signal> {
    let (dir, name) = match rel.rfind('/') {
        Some(i) => (&rel[..i], &rel[i + 1..]),
        None => ("", rel),
    };
    let mut signals = Vec::new();
    if !dir.is_empty() {
        signals.push(Signal::new(SOURCE_PATH, "dir", dir, 1.0));
    }
    let p = parse_filename(name);
    let mut push = |key: &str, value: Option<String>, confidence: f64| {
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            signals.push(Signal::new(SOURCE_FILENAME, key, &value, confidence));
        }
    };
    push("cleaned", Some(p.cleaned), 1.0);
    let series_confidence = if p.series_guessed { 0.5 } else { 0.75 };
    push("series", p.series, series_confidence);
    push("title", p.title, 0.6);
    push("volume", p.volume.map(|v| v.to_string()), 0.9);
    push("issue", p.issue, 0.9);
    push("issue_count", p.issue_count.map(|v| v.to_string()), 0.9);
    push("year", p.year.map(|v| v.to_string()), 0.8);
    push("edition", p.edition, 0.85);
    push("edition_prefix", p.edition_prefix, 0.6);
    push("category", p.category, 0.8);
    push("product_code", p.product_code, 0.7);
    for tag in p.tags {
        push("tag", Some(tag), 0.5);
    }
    signals
}

/// Content signals for the file at `path`, by media type. Errors and panics in the
/// format parsers become `Err` with a message.
pub fn content_signals(path: &Path, media_type: &str) -> Result<Vec<Signal>, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let extractor: fn(&Path) -> Result<Vec<Signal>, String> = match (media_type, ext.as_str()) {
        ("application/vnd.comicbook+zip", _) | ("application/zip", "cbz") => comicinfo::extract,
        ("application/epub+zip", _) | ("application/zip", "epub") => epub::extract,
        ("application/pdf", _) => pdf::extract,
        _ => return Ok(Vec::new()),
    };
    match catch_unwind(AssertUnwindSafe(|| extractor(path))) {
        Ok(result) => result,
        Err(_) => Err("extractor panicked".to_owned()),
    }
}

/// Text of the first entry of the ZIP at `path` whose name satisfies `wanted`
/// (at most [`MAX_ENTRY_BYTES`]), or `None` if there is no such entry.
pub(crate) fn zip_entry_text(
    path: &Path,
    wanted: impl Fn(&str) -> bool,
) -> Result<Option<String>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let Some(name) = archive.file_names().find(|n| wanted(n)).map(str::to_owned) else {
        return Ok(None);
    };
    let entry = archive.by_name(&name).map_err(|e| e.to_string())?;
    if entry.size() > MAX_ENTRY_BYTES {
        return Err(format!("{name} is too large"));
    }
    let mut bytes = Vec::new();
    entry
        .take(MAX_ENTRY_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// What [`run`] did.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ExtractReport {
    /// Blobs whose content was (re-)extracted.
    pub content: usize,
    /// Blobs whose path/filename signals were recomputed.
    pub paths: usize,
    /// `(path, message)` of files an extractor failed on (not fatal).
    pub errors: Vec<(String, String)>,
    pub cancelled: bool,
}

struct Pending {
    hash: ContentHash,
    size: u64,
    media_type: String,
    path: String,
    content_ver: Option<i64>,
    path_key: Option<String>,
    disk_path: Option<String>,
}

fn path_key(path: &str) -> String {
    format!("{PATH_VERSION}:{path}")
}

/// Bring the signals of every present blob up to date.
pub(crate) fn run(
    catalog: &mut Catalog,
    root: &Path,
    progress: &dyn AnalysisSink,
    cancel: &AtomicBool,
) -> Result<ExtractReport> {
    let mut report = ExtractReport::default();
    let pending: Vec<Pending> = {
        let mut stmt = catalog.conn().prepare(
            "SELECT b.hash, b.media_type, min(l.path), e.content_ver, e.path_key,
                    l.disk_path, b.size
             FROM blobs b
             JOIN locations l ON l.hash = b.hash AND l.state = 'present'
             LEFT JOIN extract_state e ON e.hash = b.hash
             GROUP BY b.hash",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Pending {
                hash: r.get(0)?,
                size: r.get(6)?,
                media_type: r.get(1)?,
                path: r.get(2)?,
                content_ver: r.get(3)?,
                path_key: r.get(4)?,
                disk_path: r.get(5)?,
            })
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };

    // Path and filename signals: cheap, done inline.
    {
        let tx = catalog.conn_mut().transaction()?;
        for blob in &pending {
            let key = path_key(&blob.path);
            if blob.path_key.as_deref() == Some(key.as_str()) {
                continue;
            }
            tx.prepare_cached(
                "DELETE FROM signals WHERE hash = ?1 AND source IN ('path', 'filename')",
            )?
            .execute([blob.hash])?;
            insert_signals(&tx, blob.hash, &path_signals(&blob.path))?;
            tx.prepare_cached(
                "INSERT INTO extract_state(hash, path_key) VALUES (?1, ?2)
                 ON CONFLICT(hash) DO UPDATE SET path_key = excluded.path_key",
            )?
            .execute(params![blob.hash, key])?;
            report.paths += 1;
        }
        tx.commit()?;
    }

    // Content signals: cached by hash, read in parallel.
    let todo: Vec<&Pending> = pending
        .iter()
        .filter(|b| b.content_ver.unwrap_or(0) < CONTENT_VERSION)
        .collect();
    let total = todo.len() as u64;
    let done = AtomicU64::new(0);
    let budget = ByteBudget::new(PDF_BUDGET_BYTES);
    for batch in todo.chunks(BATCH) {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        let results: Vec<_> = batch
            .par_iter()
            .filter_map(|blob| {
                // Cancel is checked per file, so it takes effect within a batch.
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let abs = crate::filing::fsops::abs_path(
                    root,
                    blob.disk_path.as_deref().unwrap_or(&blob.path),
                );
                let pdf = blob.media_type == "application/pdf" && blob.size <= pdf::MAX_PDF_BYTES;
                let _permit = pdf.then(|| budget.acquire(blob.size));
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let result = content_signals(&abs, &blob.media_type);
                // A file that cannot even be opened failed for a transient reason
                // (gone, locked, offline): retry next time instead of caching nothing.
                let transient = result.is_err() && File::open(&abs).is_err();
                progress.progress(AnalysisProgress {
                    phase: AnalysisPhase::Extracting,
                    done: done.fetch_add(1, Ordering::Relaxed) + 1,
                    total,
                    current_path: Some(blob.path.clone()),
                });
                Some((*blob, result, transient))
            })
            .collect();
        let tx = catalog.conn_mut().transaction()?;
        for (blob, result, transient) in results {
            if transient {
                let message = result.err().unwrap_or_default();
                tracing::debug!(path = %blob.path, %message, "extraction will be retried");
                report.errors.push((blob.path.clone(), message));
                continue;
            }
            let signals = match result {
                Ok(signals) => signals,
                Err(message) => {
                    tracing::debug!(path = %blob.path, %message, "extraction failed");
                    report.errors.push((blob.path.clone(), message));
                    Vec::new()
                }
            };
            tx.prepare_cached(&format!(
                "DELETE FROM signals WHERE hash = ?1 AND source IN ({CONTENT_SOURCES})"
            ))?
            .execute([blob.hash])?;
            insert_signals(&tx, blob.hash, &signals)?;
            tx.prepare_cached(
                "INSERT INTO extract_state(hash, content_ver) VALUES (?1, ?2)
                 ON CONFLICT(hash) DO UPDATE SET content_ver = excluded.content_ver",
            )?
            .execute(params![blob.hash, CONTENT_VERSION])?;
            report.content += 1;
        }
        tx.commit()?;
    }
    if cancel.load(Ordering::Relaxed) {
        report.cancelled = true;
    }
    Ok(report)
}

/// Limits the bytes of files being loaded at once (see [`PDF_BUDGET_BYTES`]).
pub(crate) struct ByteBudget {
    limit: u64,
    used: std::sync::Mutex<u64>,
    freed: std::sync::Condvar,
}

/// Bytes taken from a [`ByteBudget`], given back on drop.
pub(crate) struct Permit<'a> {
    budget: &'a ByteBudget,
    bytes: u64,
}

impl ByteBudget {
    pub(crate) fn new(limit: u64) -> ByteBudget {
        ByteBudget {
            limit,
            used: std::sync::Mutex::new(0),
            freed: std::sync::Condvar::new(),
        }
    }

    /// Wait until `bytes` fit (a file larger than the whole budget waits until it can
    /// run alone).
    pub(crate) fn acquire(&self, bytes: u64) -> Permit<'_> {
        let bytes = bytes.min(self.limit);
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        while *used > 0 && *used + bytes > self.limit {
            used = self.freed.wait(used).unwrap_or_else(|e| e.into_inner());
        }
        *used += bytes;
        Permit {
            budget: self,
            bytes,
        }
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut used = self.budget.used.lock().unwrap_or_else(|e| e.into_inner());
        *used -= self.bytes;
        self.budget.freed.notify_all();
    }
}

pub(crate) fn insert_signals(
    conn: &Connection,
    hash: ContentHash,
    signals: &[Signal],
) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "INSERT INTO signals(hash, source, key, value, confidence) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for s in signals {
        stmt.execute(params![hash, s.source, s.key, s.value, s.confidence])?;
    }
    Ok(())
}

#[cfg(test)]
mod budget_tests {
    use super::ByteBudget;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn byte_budget_bounds_concurrent_loads() {
        let budget = ByteBudget::new(100);
        let in_flight = AtomicU64::new(0);
        let peak = AtomicU64::new(0);
        std::thread::scope(|scope| {
            for size in [60, 60, 30, 30, 250, 10, 90] {
                let (budget, in_flight, peak) = (&budget, &in_flight, &peak);
                scope.spawn(move || {
                    let permit = budget.acquire(size);
                    let now = in_flight.fetch_add(permit.bytes, Ordering::SeqCst) + permit.bytes;
                    peak.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    in_flight.fetch_sub(permit.bytes, Ordering::SeqCst);
                });
            }
        });
        assert!(peak.load(Ordering::SeqCst) <= 100);
        assert_eq!(*budget.used.lock().unwrap(), 0);
    }
}

#[cfg(test)]
pub(crate) mod test_files {
    //! Builders for tiny CBZ / EPUB / PDF files used by tests.
    use std::io::Write;

    pub fn zip_with(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut out);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            for (name, content) in entries {
                zip.start_file(*name, options).unwrap();
                zip.write_all(content.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        out.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_signals_cover_dir_and_name() {
        let signals = path_signals("Marvel/Daredevil/Daredevil v01 (2019).cbz");
        let get = |source: &str, key: &str| {
            signals
                .iter()
                .find(|s| s.source == source && s.key == key)
                .map(|s| s.value.as_str())
        };
        assert_eq!(get(SOURCE_PATH, "dir"), Some("Marvel/Daredevil"));
        assert_eq!(get(SOURCE_FILENAME, "series"), Some("Daredevil"));
        assert_eq!(get(SOURCE_FILENAME, "volume"), Some("1"));
        assert_eq!(get(SOURCE_FILENAME, "year"), Some("2019"));
        assert!(path_signals("top.pdf").iter().all(|s| s.key != "dir"));
    }

    #[test]
    fn cbz_with_comicinfo() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.cbz");
        let xml = "<ComicInfo><Series>Saga</Series><Volume>3</Volume><Publisher>Image</Publisher></ComicInfo>";
        std::fs::write(
            &path,
            test_files::zip_with(&[("page001.jpg", "jpeg"), ("ComicInfo.xml", xml)]),
        )
        .unwrap();
        let signals = content_signals(&path, "application/vnd.comicbook+zip").unwrap();
        assert!(signals
            .iter()
            .any(|s| s.source == SOURCE_COMICINFO && s.key == "publisher" && s.value == "Image"));
        assert!(signals.iter().any(|s| s.key == "volume" && s.value == "3"));
    }

    #[test]
    fn cbz_without_comicinfo_has_no_signals() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.cbz");
        std::fs::write(&path, test_files::zip_with(&[("page001.jpg", "jpeg")])).unwrap();
        assert!(content_signals(&path, "application/vnd.comicbook+zip")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn epub_with_opf() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.epub");
        let container = r#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#;
        let opf = r#"<package><metadata><dc:title>Guards! Guards!</dc:title><dc:creator>Terry Pratchett</dc:creator><meta name="calibre:series" content="Discworld"/><meta name="calibre:series_index" content="8"/></metadata></package>"#;
        std::fs::write(
            &path,
            test_files::zip_with(&[
                ("mimetype", "application/epub+zip"),
                ("META-INF/container.xml", container),
                ("OEBPS/content.opf", opf),
            ]),
        )
        .unwrap();
        let signals = content_signals(&path, "application/epub+zip").unwrap();
        let get = |key: &str| {
            signals
                .iter()
                .find(|s| s.key == key)
                .map(|s| s.value.as_str())
        };
        assert_eq!(get("title"), Some("Guards! Guards!"));
        assert_eq!(get("author"), Some("Terry Pratchett"));
        assert_eq!(get("series"), Some("Discworld"));
        assert_eq!(get("series_index"), Some("8"));
    }

    #[test]
    fn broken_archives_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.cbz");
        std::fs::write(&path, b"PK\x03\x04 truncated").unwrap();
        assert!(content_signals(&path, "application/vnd.comicbook+zip").is_err());
        let missing = dir.path().join("missing.epub");
        assert!(content_signals(&missing, "application/epub+zip").is_err());
        assert!(content_signals(&path, "image/png").unwrap().is_empty());
    }
}
