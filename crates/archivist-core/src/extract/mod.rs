//! Signal extraction (design §6.1): evidence about each blob from its folder path, its
//! file name and embedded metadata (ComicInfo.xml, EPUB OPF, PDF info: read by the PDF
//! helper process, see [`pdf`]).
//!
//! Signals live in the `signals` table. Content-derived signals are extracted once per
//! hash (and extractor version, see [`CONTENT_VERSION`]); path and filename signals are
//! recomputed whenever the blob's location changes. Every extractor is best-effort:
//! failures produce no signals and a debug log line, never an analysis error.

pub(crate) mod archive;
mod comicinfo;
mod epub;
pub mod filename;
mod nfo;
mod pdf;
pub mod unpack;
pub(crate) mod xml;

pub(crate) use comicinfo::split_list;
pub use filename::{parse_filename, ParsedName};

use crate::{
    analyze::{AnalysisPhase, AnalysisProgress, AnalysisSink},
    catalog::Catalog,
    hash::ContentHash,
    thumbs::RenderConfig,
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
/// 4: PDF details come from PDFium in the helper process (PDFs over 200 MB, skipped
/// before, get details too).
pub const CONTENT_VERSION: i64 = 4;
/// Bump when path/filename parsing changes so those signals are recomputed.
/// 5: item types from names (`type`: a `Maps/` folder is a Map).
/// 6: core rules and supplements by name ("Core Rulebook", "Expansion").
pub const PATH_VERSION: i64 = 6;

pub const SOURCE_PATH: &str = "path";
pub const SOURCE_FILENAME: &str = "filename";
pub const SOURCE_COMICINFO: &str = "comicinfo";
pub const SOURCE_OPF: &str = "opf";
pub const SOURCE_PDFINFO: &str = "pdfinfo";
/// Details in an `.nfo` file beside a video.
pub const SOURCE_NFO: &str = "nfo";
pub const SOURCE_USER: &str = "user";

/// Sources derived from file content (cached by hash).
const CONTENT_SOURCES: &str = "'comicinfo', 'opf', 'pdfinfo', 'nfo'";
/// Blobs whose content is extracted per committed batch.
const BATCH: usize = 64;
/// Size of [`BUDGET`].
pub(crate) const BUDGET_BYTES: u64 = 256 * 1024 * 1024;
/// Bytes of file content held in this process at once, across extraction, thumbnails
/// and the reader together (archive entries and images being decoded): one pool, so
/// peak memory stays near this however many of them run. A larger request waits until
/// it can run alone. (PDFs, RAR and 7z are parsed in helper processes, which have their
/// own limits.)
pub(crate) static BUDGET: ByteBudget = ByteBudget::new(BUDGET_BYTES);
/// Largest metadata file read out of an archive.
const MAX_ENTRY_BYTES: u64 = 4 * 1024 * 1024;

/// One piece of evidence about a blob.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Signal {
    /// `path` | `filename` | `comicinfo` | `opf` | `pdfinfo` | `nfo` | `user` | `provider:<id>`.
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

/// Signals from a blob's relative path (`dir`) and its file name. The name of an additional
/// folder of the library says nothing about its files.
pub fn path_signals(rel: &str) -> Vec<Signal> {
    let rel = crate::folders::inner(rel);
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
    push("format", p.format, 0.8);
    push("level_range", p.level_range, 0.7);
    for tag in p.tags {
        push("tag", Some(tag), 0.5);
    }
    if crate::video::is_video(rel) {
        let quality = crate::video::quality(rel);
        push("quality", quality.resolution, 0.9);
        push("quality", quality.hdr.then(|| "HDR".to_owned()), 0.9);
        push("quality", quality.source, 0.9);
    }
    push("type", type_hint(rel).map(str::to_owned), 0.7);
    signals
}

/// Words in a file or folder name that say what kind of item it is, and the type they
/// name. Only applied when the library has that type (`[types]`, closed list).
const TYPE_WORDS: &[(&[&str], &str)] = &[
    (
        &[
            "map",
            "maps",
            "battlemap",
            "battlemaps",
            "battle map",
            "battle maps",
            "poster map",
        ],
        "Map",
    ),
    (&["token", "tokens"], "Token"),
    (&["handout", "handouts"], "Handout"),
    (
        &["character sheet", "character sheets", "charsheet"],
        "Character sheet",
    ),
    (
        &["gm screen", "dm screen", "game master screen"],
        "GM screen",
    ),
    (
        &[
            "campaign setting",
            "campaign settings",
            "setting book",
            "setting guide",
            "gazetteer",
            "gazetteers",
        ],
        "Setting",
    ),
    (
        &[
            "magazine",
            "magazines",
            "zine",
            "zines",
            "fanzine",
            "fanzines",
        ],
        "Magazine",
    ),
    (&["gm advice", "gm tips", "game mastering"], "GM advice"),
    // The game's own rules vs. books that add to them.
    (
        &[
            "core rulebook",
            "core rulebooks",
            "core rule book",
            "core rules",
            "corebook",
            "core book",
            "basic rules",
            "quickstart",
            "quick start",
            "quick start rules",
            "quickstarts",
            "starter set",
            "starter sets",
            "beginner box",
        ],
        "Core rules",
    ),
    (
        &[
            "expansion",
            "expansions",
            "rules expansion",
            "sourcebook",
            "sourcebooks",
            "source book",
            "source books",
            "supplement",
            "supplements",
            "splatbook",
            "splatbooks",
        ],
        "Supplement",
    ),
];

/// The item type a path suggests: by extension (audio, 3D models), then by the words of
/// the file name, then of its folders (nearest first).
pub fn type_hint(rel: &str) -> Option<&'static str> {
    let lower = rel.to_lowercase();
    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or_default();
    match ext {
        "mp3" | "wav" | "ogg" | "flac" | "m4a" => return Some("Audio"),
        "stl" | "obj" | "3mf" => return Some("3D model"),
        _ => {}
    }
    let parts: Vec<&str> = lower.split('/').collect();
    for (i, part) in parts.iter().rev().enumerate() {
        // The file name without its extension, then each folder.
        let part = if i == 0 {
            part.rsplit_once('.').map_or(*part, |(stem, _)| stem)
        } else {
            part
        };
        let text = format!(" {} ", crate::ontology::normalize::normalize_text(part));
        for (words, name) in TYPE_WORDS {
            if words.iter().any(|w| text.contains(&format!(" {w} "))) {
                return Some(name);
            }
        }
    }
    None
}

/// Content signals for the file at `path`, by media type. Errors and panics in the
/// format parsers become `Err` with a message.
pub fn content_signals(path: &Path, media_type: &str) -> Result<Vec<Signal>, String> {
    let Some(extractor) = extractor_for(path, media_type) else {
        return Ok(Vec::new());
    };
    match catch_unwind(AssertUnwindSafe(|| extractor(path))) {
        Ok(result) => result,
        Err(_) => Err("extractor panicked".to_owned()),
    }
}

/// Media type of a comic archive that is a ZIP (CBZ).
pub(crate) const COMIC_ZIP: &str = "application/vnd.comicbook+zip";
/// Media type of a comic archive that is a RAR (CBR).
pub(crate) const COMIC_RAR: &str = "application/vnd.comicbook-rar";
/// Media type of a comic archive that is a 7z (CB7).
pub(crate) const COMIC_7Z: &str = "application/x-cb7";
/// Generic RAR and 7z containers.
pub(crate) const RAR: &str = "application/vnd.rar";
pub(crate) const SEVEN_Z: &str = "application/x-7z-compressed";
/// PDF.
pub(crate) const PDF: &str = "application/pdf";

type Extractor = fn(&Path) -> Result<Vec<Signal>, String>;

fn extractor_for(path: &Path, media_type: &str) -> Option<Extractor> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match (media_type, ext.as_str()) {
        // XML or plain text, whichever program wrote it.
        (_, "nfo") => Some(nfo::extract),
        // Comic archives of any container (sniffed when read), also as recorded by
        // an older scan that only knew the generic container.
        (COMIC_ZIP | COMIC_RAR | COMIC_7Z, _)
        | ("application/zip", "cbz" | "cbr" | "cb7")
        | (RAR, "cbr" | "cbz" | "cb7")
        | (SEVEN_Z, "cb7" | "cbz" | "cbr") => Some(comicinfo::extract),
        ("application/epub+zip", _) | ("application/zip", "epub") => Some(epub::extract),
        _ => None,
    }
}

/// Text of the first entry of the ZIP at `path` whose name satisfies `wanted`
/// (at most [`MAX_ENTRY_BYTES`]), or `None` if there is no such entry.
pub(crate) fn zip_entry_text(
    path: &Path,
    wanted: impl Fn(&str) -> bool,
) -> Result<Option<String>, String> {
    let mut archive = open_zip(path).map_err(|e| e.to_string())?;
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

/// Why a file's content could not be read: an I/O problem that may go away (gone,
/// locked, offline: retried later), or content that cannot be parsed (cached).
#[derive(Debug)]
pub(crate) enum ReadError {
    Io(std::io::Error),
    Bad(String),
}

impl From<std::io::Error> for ReadError {
    /// Decoding errors surface as `io::Error`s too (inflate, truncated archives): those
    /// are about the content, not the device.
    fn from(e: std::io::Error) -> ReadError {
        use std::io::ErrorKind::*;
        match e.kind() {
            InvalidData | InvalidInput | UnexpectedEof | Unsupported => {
                ReadError::Bad(e.to_string())
            }
            _ => ReadError::Io(e),
        }
    }
}

impl From<String> for ReadError {
    fn from(message: String) -> ReadError {
        ReadError::Bad(message)
    }
}

impl From<zip::result::ZipError> for ReadError {
    fn from(e: zip::result::ZipError) -> ReadError {
        match e {
            zip::result::ZipError::Io(e) => e.into(),
            e => ReadError::Bad(e.to_string()),
        }
    }
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Io(e) => e.fmt(f),
            ReadError::Bad(message) => f.write_str(message),
        }
    }
}

/// Most entries an archive's central directory may list.
pub(crate) const MAX_ZIP_ENTRIES: u64 = 100_000;
/// Largest central directory read (the zip crate loads all of it).
pub(crate) const MAX_ZIP_DIRECTORY: u64 = 32 * 1024 * 1024;

/// Open the ZIP at `path`, refusing archives whose central directory lists more than
/// [`MAX_ZIP_ENTRIES`] entries or is larger than [`MAX_ZIP_DIRECTORY`] before the zip
/// crate reads it.
pub(crate) fn open_zip(path: &Path) -> Result<zip::ZipArchive<File>, ReadError> {
    open_zip_file(File::open(path)?)
}

/// [`open_zip`] for a file that is already open (opened with
/// [`crate::cloud::open_local`], say).
pub(crate) fn open_zip_file(mut file: File) -> Result<zip::ZipArchive<File>, ReadError> {
    let (entries, size) = zip_directory_size(&mut file)?;
    if entries > MAX_ZIP_ENTRIES {
        return Err(ReadError::Bad(format!(
            "archive lists {entries} entries (more than {MAX_ZIP_ENTRIES})"
        )));
    }
    if size > MAX_ZIP_DIRECTORY {
        return Err(ReadError::Bad(format!(
            "archive directory is {size} bytes (more than {MAX_ZIP_DIRECTORY})"
        )));
    }
    Ok(zip::ZipArchive::new(file)?)
}

/// `(entries, bytes)` of the central directory, from the end-of-central-directory
/// record (and its ZIP64 version). `(0, 0)` when there is none: the zip crate then
/// reports the archive as invalid. The zip crate falls back to an earlier end record
/// when the last one does not work out, so every end record in the tail counts and
/// the largest claim wins (review X7).
fn zip_directory_size(file: &mut File) -> std::io::Result<(u64, u64)> {
    use std::io::{Seek, SeekFrom};
    const EOCD: &[u8] = b"PK\x05\x06";
    let len = file.seek(SeekFrom::End(0))?;
    let tail_len = len.min(22 + 65_535);
    file.seek(SeekFrom::Start(len - tail_len))?;
    let mut tail = Vec::with_capacity(tail_len as usize);
    file.by_ref().take(tail_len).read_to_end(&mut tail)?;
    let mut found = (0, 0);
    let candidates: Vec<usize> = tail
        .windows(4)
        .enumerate()
        .filter(|(at, w)| *w == EOCD && at + 22 <= tail.len())
        .map(|(at, _)| at)
        .collect();
    for (n, &at) in candidates.iter().rev().enumerate() {
        let claim = match end_record_size(file, &tail, at, len - tail_len) {
            Ok(claim) => claim,
            // The last record decides whether the archive is damaged; an earlier one
            // that does not parse is one the zip crate cannot use either.
            Err(e) if n == 0 => return Err(e),
            Err(_) => continue,
        };
        found = (found.0.max(claim.0), found.1.max(claim.1));
    }
    Ok(found)
}

/// `(entries, bytes)` claimed by the end record at `at` in `tail` (which starts at
/// file offset `base`).
fn end_record_size(
    file: &mut File,
    tail: &[u8],
    at: usize,
    base: u64,
) -> std::io::Result<(u64, u64)> {
    use std::io::{Seek, SeekFrom};
    let u16_at = |i: usize| u64::from(u16::from_le_bytes([tail[at + i], tail[at + i + 1]]));
    let u32_at = |i: usize| {
        u64::from(u32::from_le_bytes([
            tail[at + i],
            tail[at + i + 1],
            tail[at + i + 2],
            tail[at + i + 3],
        ]))
    };
    let (entries, size) = (u16_at(10), u32_at(12));
    if entries != 0xFFFF && size != 0xFFFF_FFFF {
        return Ok((entries, size));
    }
    // ZIP64: the locator sits right before the record and points at the ZIP64 record.
    let locator = base + at as u64;
    if locator < 20 {
        return Ok((entries, size));
    }
    let mut buf = [0u8; 20];
    file.seek(SeekFrom::Start(locator - 20))?;
    file.read_exact(&mut buf)?;
    if &buf[..4] != b"PK\x06\x07" {
        return Ok((entries, size));
    }
    let record = u64::from_le_bytes(buf[8..16].try_into().unwrap_or_default());
    let mut rec = [0u8; 56];
    file.seek(SeekFrom::Start(record))?;
    if file.read_exact(&mut rec).is_err() || &rec[..4] != b"PK\x06\x06" {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "damaged ZIP64 directory record",
        ));
    }
    let u64_at = |i: usize| u64::from_le_bytes(rec[i..i + 8].try_into().unwrap_or_default());
    Ok((u64_at(32), u64_at(40)))
}

/// Media types (and extensions) [`content_signals`] reads.
fn has_content_extractor(path: &Path, media_type: &str) -> bool {
    extractor_for(path, media_type).is_some()
}

/// Marker of an extraction in progress (see [`crate::attempt`]).
fn extract_marker(root: &Path, hash: &ContentHash) -> std::path::PathBuf {
    root.join(crate::META_DIR)
        .join(ATTEMPTS_DIR)
        .join(format!("{}.extract", hash.to_hex()))
}

/// Folder of extraction "attempting" markers inside `.archivist/`.
pub const ATTEMPTS_DIR: &str = "attempts";

/// What [`run`] did.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ExtractReport {
    /// Blobs whose content was (re-)extracted.
    pub content: usize,
    /// Blobs whose path/filename signals were recomputed.
    pub paths: usize,
    /// `(path, message)` of files an extractor failed on (not fatal).
    pub errors: Vec<(String, String)>,
    /// Files that changed since the last scan and were therefore not read (also
    /// listed in `errors`): scan again (review C21).
    pub changed: usize,
    pub cancelled: bool,
}

struct Pending {
    hash: ContentHash,
    media_type: String,
    path: String,
    content_ver: Option<i64>,
    path_key: Option<String>,
    disk_path: Option<String>,
    /// Size and modification time (ns) the last scan recorded for `path`.
    seen_size: i64,
    seen_mtime: i64,
}

/// Whether the file at `abs` still has the size and modification time the scan
/// recorded, i.e. is (as far as can be told without hashing) the content whose hash
/// the catalog has for it. `None` when it cannot be inspected at all.
fn unchanged_since_scan(abs: &Path, size: i64, mtime: i64) -> Option<bool> {
    let meta = std::fs::metadata(abs).ok()?;
    let len = i64::try_from(meta.len()).unwrap_or(i64::MAX);
    Some(len == size && crate::scan::walk::mtime_nanos(&meta) == mtime)
}

/// What [`run`] reports for a file that changed since the last scan.
pub const CHANGED_SINCE_SCAN: &str = "changed since the last scan: scan again";

fn path_key(path: &str) -> String {
    format!("{PATH_VERSION}:{path}")
}

/// Bring the signals of every present blob up to date. PDF details need the PDF helper
/// (`renderer`); without it PDFs are left for a later run.
pub(crate) fn run(
    catalog: &mut Catalog,
    roots: &crate::folders::Roots,
    renderer: Option<&RenderConfig>,
    progress: &dyn AnalysisSink,
    cancel: &AtomicBool,
) -> Result<ExtractReport> {
    let mut report = ExtractReport::default();
    let pending: Vec<Pending> = {
        let mut stmt = catalog.conn().prepare(
            "SELECT b.hash, b.media_type, min(l.path), e.content_ver, e.path_key,
                    l.disk_path, l.size, l.mtime
             FROM blobs b
             JOIN locations l ON l.hash = b.hash AND l.state = 'present'
             LEFT JOIN extract_state e ON e.hash = b.hash
             GROUP BY b.hash",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Pending {
                hash: r.get(0)?,
                media_type: r.get(1)?,
                path: r.get(2)?,
                content_ver: r.get(3)?,
                path_key: r.get(4)?,
                disk_path: r.get(5)?,
                seen_size: r.get(6)?,
                seen_mtime: r.get(7)?,
            })
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };

    // Path and filename signals: cheap, done inline.
    {
        let tx = catalog.conn_mut().transaction()?;
        for (i, blob) in pending.iter().enumerate() {
            // Each blob's path signals stand alone (`path_key` says which are done), so
            // a cancel keeps those written so far.
            if i % 256 == 0 && cancel.load(Ordering::Relaxed) {
                break;
            }
            let key = path_key(crate::folders::inner(&blob.path));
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
                    roots,
                    blob.disk_path.as_deref().unwrap_or(&blob.path),
                );
                // PDFs: read by the PDFium helper process ([`pdf`]). Without one they
                // stay pending (nothing cached) until a renderer is set.
                let is_pdf = blob.media_type == PDF;
                if is_pdf && renderer.is_none() {
                    return None;
                }
                // Details belong to the content the scan hashed (review C21): a file
                // replaced since then is not read, and one replaced while it is read is
                // not kept. Its hash stays unextracted until a scan has seen it again.
                let unchanged = || unchanged_since_scan(&abs, blob.seen_size, blob.seen_mtime);
                if unchanged() == Some(false) {
                    return Some((*blob, Err(CHANGED_SINCE_SCAN.to_owned()), Fate::Changed));
                }
                // An "attempting" marker: if parsing kills the process, the file is
                // skipped (no metadata) next time, until CONTENT_VERSION changes.
                let marker = extract_marker(roots.main(), &blob.hash);
                // Evicted to the cloud since the last scan: skip, retry later (C13).
                let local = crate::cloud::ensure_local(&abs);
                let guarded = local.is_ok() && has_content_extractor(&abs, &blob.media_type);
                let attempt = guarded.then(|| crate::attempt::begin(&marker, CONTENT_VERSION));
                let crashed = matches!(attempt, Some(crate::attempt::Begin::Crashed));
                let mut retry = false;
                // The local check also guards the PDF helper: opening an evicted file
                // there would download it.
                let result = if let Err(e) = &local {
                    Err(e.to_string())
                } else if crashed {
                    Err("skipped: reading this file stopped Archivist last time".to_owned())
                } else if let (true, Some(config)) = (is_pdf, renderer) {
                    pdf::extract(config, &abs, cancel).map_err(|e| {
                        retry = e.retry;
                        e.message
                    })
                } else {
                    content_signals(&abs, &blob.media_type)
                };
                drop(attempt);
                // Stopped by a cancel (the PDF helper is killed): not read, not an
                // error; the next analysis reads it.
                if retry && result.is_err() && cancel.load(Ordering::Relaxed) {
                    return None;
                }
                // A file that cannot even be opened failed for a transient reason
                // (gone, locked, offline, evicted to the cloud), as did a PDF helper that
                // ran out of time or could not run: retry next time instead of caching
                // nothing.
                let transient = !crashed
                    && result.is_err()
                    && (retry || crate::cloud::open_local(&abs).is_err());
                progress.progress(AnalysisProgress {
                    phase: AnalysisPhase::Extracting,
                    done: done.fetch_add(1, Ordering::Relaxed) + 1,
                    total,
                    current_path: Some(blob.path.clone()),
                });
                let fate = if crashed {
                    Fate::Crashed
                } else if !transient && unchanged() == Some(false) {
                    return Some((*blob, Err(CHANGED_SINCE_SCAN.to_owned()), Fate::Changed));
                } else if transient {
                    Fate::Transient
                } else {
                    Fate::Read
                };
                Some((*blob, result, fate))
            })
            .collect();
        let tx = catalog.conn_mut().transaction()?;
        for (blob, result, fate) in &results {
            let blob = *blob;
            let result = result.clone();
            if *fate == Fate::Changed {
                tracing::debug!(path = %blob.path, "changed since the last scan; not read");
                report
                    .errors
                    .push((blob.path.clone(), CHANGED_SINCE_SCAN.to_owned()));
                report.changed += 1;
                continue;
            }
            if *fate == Fate::Transient {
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
        // The skip is recorded (content_ver is current): the crash markers can go.
        for (blob, _, fate) in &results {
            if *fate == Fate::Crashed {
                crate::attempt::clear(&extract_marker(roots.main(), &blob.hash));
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        report.cancelled = true;
    }
    Ok(report)
}

/// How reading one file went, besides its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Read,
    /// It could not be opened (gone, locked, offline, evicted), or the PDF helper
    /// timed out or could not run: retried next time.
    Transient,
    /// Skipped because it stopped Archivist last time.
    Crashed,
    /// It is not (or no longer) the content the scan hashed (review C21).
    Changed,
}

/// Limits the bytes of files being loaded at once (see [`BUDGET`]).
#[derive(Debug)]
pub(crate) struct ByteBudget {
    limit: u64,
    used: std::sync::Mutex<u64>,
    freed: std::sync::Condvar,
}

/// Bytes taken from a [`ByteBudget`], given back on drop.
#[derive(Debug)]
pub(crate) struct Permit<'a> {
    budget: &'a ByteBudget,
    bytes: u64,
}

impl ByteBudget {
    pub(crate) const fn new(limit: u64) -> ByteBudget {
        ByteBudget {
            limit,
            used: std::sync::Mutex::new(0),
            freed: std::sync::Condvar::new(),
        }
    }

    /// Bytes taken right now.
    #[cfg(test)]
    pub(crate) fn in_use(&self) -> u64 {
        *self.used.lock().unwrap_or_else(|e| e.into_inner())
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

    /// A PDF of under 200 bytes whose cross-reference stream says each entry's first
    /// field is a terabyte wide (review X2): a parser that trusts `/W` allocates that.
    pub fn huge_xref_width_pdf() -> Vec<u8> {
        let mut out = b"%PDF-1.5\n".to_vec();
        let at = out.len();
        out.extend_from_slice(
            b"1 0 obj\n<< /Type /XRef /Size 2 /W [1099511627776 0 0] /Root 1 0 R /Length 0 >>\n\
              stream\n\nendstream\nendobj\n",
        );
        out.extend_from_slice(format!("startxref\n{at}\n%%EOF\n").as_bytes());
        out
    }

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
    fn oversized_zip_directories_are_refused_before_reading() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.cbz");
        let good = test_files::zip_with(&[("ComicInfo.xml", "<ComicInfo/>")]);
        std::fs::write(&path, &good).unwrap();
        assert!(open_zip(&path).is_ok());

        // An end record claiming a 40 MiB directory.
        let mut big = good.clone();
        let at = big.windows(4).rposition(|w| w == b"PK\x05\x06").unwrap();
        big[at + 12..at + 16].copy_from_slice(&(40u32 * 1024 * 1024).to_le_bytes());
        std::fs::write(&path, &big).unwrap();
        let err = open_zip(&path).unwrap_err().to_string();
        assert!(err.contains("directory"), "{err}");

        // A ZIP64 record claiming 200,000 entries.
        let mut z64 = Vec::new();
        z64.extend(b"PK\x06\x06");
        z64.extend(44u64.to_le_bytes()); // record size
        z64.extend([45, 0, 45, 0]); // versions
        z64.extend([0u8; 8]); // disk numbers
        z64.extend(200_000u64.to_le_bytes()); // entries on this disk
        z64.extend(200_000u64.to_le_bytes()); // entries
        z64.extend(1000u64.to_le_bytes()); // directory size
        z64.extend(0u64.to_le_bytes()); // directory offset
        z64.extend(b"PK\x06\x07");
        z64.extend(0u32.to_le_bytes());
        z64.extend(0u64.to_le_bytes()); // the record is at offset 0
        z64.extend(1u32.to_le_bytes());
        z64.extend(b"PK\x05\x06");
        z64.extend([0u8; 4]);
        z64.extend([0xFF; 4]); // entries: see ZIP64
        z64.extend([0xFF; 8]);
        z64.extend([0u8; 2]);
        std::fs::write(&path, &z64).unwrap();
        let err = open_zip(&path).unwrap_err().to_string();
        assert!(err.contains("200000 entries"), "{err}");
        assert!(content_signals(&path, "application/vnd.comicbook+zip").is_err());

        // Review X7: an earlier end record claiming a 40 MiB directory, behind a
        // harmless-looking last one, counts too: the zip crate may fall back to it.
        let mut hidden = big.clone();
        hidden.extend(b"PK\x05\x06");
        hidden.extend([0u8; 18]);
        std::fs::write(&path, &hidden).unwrap();
        let err = open_zip(&path).unwrap_err().to_string();
        assert!(err.contains("directory"), "{err}");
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
