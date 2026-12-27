//! The indexing worker (`docs/indexing.md` §5): core code, so the CLI does everything the
//! app does. It reads the catalog only through a [`ReadOnlyLibrary`] (it never writes
//! the catalog and needs no library lock) and writes only the index, holding the index
//! lock ([`TextIndex::open_writer`]).
//!
//! A pass ([`Worker::run`]):
//! 1. **Reconcile** with the catalog (§5.1): a hash is live while it has a `present` or
//!    `pending` (online-only) location; other indexed hashes (all locations missing or
//!    excluded, superseded, or no item any more) are orphaned — not searchable, kept for
//!    [`super::ORPHAN_RETENTION`], then purged (§4.6). PDFs with a present location and
//!    no text at this `TEXT_VERSION` (and no outcome at it) are queued, as are EPUBs and
//!    plain-text / HTML files ([`text_kind`]). Order (§5.1): books opened in the reader
//!    in the last [`RECENT`] first, most recent first, then small files first.
//! 2. **Read** each queued hash whose `not_before` has passed, one at a time, with the
//!    verified read of §5.3 (`read_verified`): a present location whose size, mtime and
//!    file key equal the catalog row and that is on this computer (`cloud::ensure_local`,
//!    which never downloads); the PDF helper's `--text` mode; then the same stat again
//!    and a BLAKE3 re-hash that must equal the queued hash. Any mismatch discards the
//!    text and sets `not_before` (the next scan sees what the file now holds). An
//!    online-only file is skipped and stays queued. Without a renderer PDFs stay queued
//!    (EPUBs and text files are still read).
//!
//!    EPUBs and text files are read in this process (`index::sections`): opened with
//!    `cloud::open_local` (never downloads), inside an "attempting" marker
//!    (`<index folder>/attempts/<hash>.attempt`, [`crate::attempt`]: a file that stops
//!    the process while it is read alone is recorded as `crashed`), with their memory
//!    taken from the process-wide byte budget (`extract::BUDGET`). A file that cannot be
//!    parsed is recorded as `declined`; an I/O error leaves it queued.
//! 3. **Write** each document in one transaction ([`TextIndex::write_doc`]).
//!
//! Cancel is checked between documents and between pages (spine documents of an
//! EPUB); a cancelled pass leaves no partial document (the transaction is never
//! started).

use super::{
    clean,
    sections::{self, Sections},
    store::{now, NewDoc, NewUnit, TextIndex},
    TEXT_VERSION,
};
use crate::{
    attempt,
    catalog::LocationInfo,
    cloud,
    extract::ReadError,
    thumbs::render::{self, PdfText, TextOutcome, TextPage},
    ContentHash, ContentState, Error, ReadOnlyLibrary, RenderConfig, Result,
};
use rusqlite::params;
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    ops::ControlFlow,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// Media type of PDFs.
const PDF: &str = "application/pdf";
/// What a refused read notes on its queue entry.
const CHANGED_NOTE: &str = "changed since the last scan: scan again";
/// Books opened in the reader this recently are indexed first (§5.1).
pub const RECENT: Duration = Duration::from_secs(90 * 24 * 60 * 60);
/// Folder of the "attempting" markers inside an index folder.
pub const ATTEMPTS_DIR: &str = "attempts";

/// What kind of text the index reads from a file of `media_type`: `pdf` (pages, by the
/// helper), `epub`, `text` or `html` (sections, in this process); `None` for files
/// without text (comics, images, …).
pub fn text_kind(media_type: &str) -> Option<&'static str> {
    match media_type {
        PDF => Some("pdf"),
        "application/epub+zip" => Some("epub"),
        "text/plain" | "text/markdown" => Some("text"),
        "text/html" | "application/xhtml+xml" => Some("html"),
        _ => None,
    }
}

/// Queue order of a hash (lower first): books opened in the reader within [`RECENT`]
/// before all others, the most recently opened first; then by size, small first.
pub fn queue_priority(state: &ContentState, now: i64) -> i64 {
    match state.read_at {
        Some(at) if at >= now - RECENT.as_secs() as i64 => -at.max(1),
        _ => i64::try_from(state.size).unwrap_or(i64::MAX),
    }
}

/// Where the worker gets a PDF's text: the PDF helper's `--text` mode (a
/// [`RenderConfig`]); tests substitute a fake.
pub(crate) trait PdfSource: Sync {
    /// The base time limit ([`render::text_limit`] grows it with the page count).
    fn timeout(&self) -> Duration;
    /// Read every page of `path` ([`render::pdf_text`]).
    fn read(
        &self,
        path: &Path,
        timeout: Duration,
        on_page: &mut dyn FnMut(TextPage) -> ControlFlow<()>,
    ) -> TextOutcome;
}

impl PdfSource for RenderConfig {
    fn timeout(&self) -> Duration {
        RenderConfig::timeout(self)
    }

    fn read(
        &self,
        path: &Path,
        timeout: Duration,
        on_page: &mut dyn FnMut(TextPage) -> ControlFlow<()>,
    ) -> TextOutcome {
        render::pdf_text(self, path, timeout, on_page)
    }
}

/// How long the worker waits before it tries a refused file again, and how long
/// orphaned text is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkerOptions {
    /// Orphaned text is purged after this long (§4.6, 30 days).
    pub retention: Duration,
    /// A file that changed since the last scan is not tried again before this long has
    /// passed (or a new pass after a scan queues its new content under its own hash).
    pub changed_retry: Duration,
}

impl Default for WorkerOptions {
    fn default() -> Self {
        WorkerOptions {
            retention: super::ORPHAN_RETENTION,
            changed_retry: Duration::from_secs(10 * 60),
        }
    }
}

/// What a pass is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexPhase {
    Reconciling,
    Reading,
    Done,
}

/// Progress of a pass, after each document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IndexProgress {
    pub phase: IndexPhase,
    /// Documents handled so far and to handle in this pass.
    pub done: u64,
    pub total: u64,
    /// Pages written so far in this pass.
    pub pages: u64,
    pub current_path: Option<String>,
}

/// Receives [`IndexProgress`] (the CLI prints it, the app forwards it).
pub trait IndexSink: Sync {
    fn progress(&self, update: IndexProgress);
}

impl IndexSink for crate::scan::NoProgress {
    fn progress(&self, _update: IndexProgress) {}
}

/// What a pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct IndexReport {
    /// Documents written (new or replaced).
    pub indexed: u64,
    /// Pages written.
    pub pages: u64,
    /// Files the helper declined (encrypted, unreadable, too large): recorded.
    pub declined: u64,
    /// Files that crashed the helper: recorded until `TEXT_VERSION` changes.
    pub crashed: u64,
    /// Files that ran out of time: stay queued, with 4 × the limit next time.
    pub timed_out: u64,
    /// Files that changed since the last scan: refused, nothing stored.
    pub changed: u64,
    /// Files skipped because they are online-only right now: stay queued.
    pub not_local: u64,
    /// PDFs left queued because there is no renderer (or it could not run).
    pub waiting_for_renderer: u64,
    /// Still queued after this pass (including the above).
    pub queued: u64,
    /// Hashes newly orphaned, and orphaned hashes live again.
    pub orphaned: u64,
    pub recovered: u64,
    /// Orphaned hashes purged after the retention period.
    pub purged: u64,
    pub cancelled: bool,
    /// The renderer could not run (`None`: fine or not needed).
    pub renderer_error: Option<String>,
    /// `(path, message)` of files that could not be indexed this time.
    pub errors: Vec<(String, String)>,
}

/// One indexing pass over a library ([`Worker::run`]).
pub struct Worker<'a> {
    library: &'a ReadOnlyLibrary,
    index: &'a mut TextIndex,
    source: Option<Box<dyn PdfSource + 'a>>,
    options: WorkerOptions,
}

/// The text read from one file.
enum Content {
    Pdf(Vec<TextPage>, PdfText),
    /// EPUB, text or HTML sections, with the kind (`epub` | `text`).
    Sections(Sections, &'static str),
}

/// What reading one hash gave.
enum Read {
    Text(Content),
    /// No present location any more (the next reconcile decides).
    Gone,
    NotLocal,
    Changed,
    Outcome(&'static str, String),
    TimedOut(String),
    /// An I/O error reading the file (locked, gone for a moment): stays queued.
    Transient(String),
    Unavailable(String),
    Cancelled,
}

/// Whether the file at `abs` still has the catalog row's size, mtime and file key.
fn stat_matches(abs: &Path, loc: &LocationInfo) -> bool {
    let Ok(meta) = std::fs::metadata(abs) else {
        return false;
    };
    if meta.len() != loc.size || crate::scan::walk::mtime_nanos(&meta) != loc.mtime {
        return false;
    }
    match (
        loc.file_key.as_deref(),
        crate::scan::platform::file_key(abs, &meta),
    ) {
        (Some(want), Some(have)) => crate::scan::platform::same_file_key(want, &have),
        _ => true,
    }
}

/// After reading: the same stat, and the content re-hashed equals `hash` (§5.3 step 4).
fn verify_after(abs: &Path, loc: &LocationInfo, hash: &ContentHash) -> Read {
    if !stat_matches(abs, loc) {
        return Read::Changed;
    }
    match crate::scan::hasher::hash_file(abs) {
        Ok(hashed) if hashed.hash == *hash && stat_matches(abs, loc) => {
            Read::Outcome("verified", String::new())
        }
        Ok(_) => Read::Changed,
        Err(e) if cloud::is_not_local(&e) => Read::NotLocal,
        Err(_) => Read::Changed,
    }
}

/// The heading path of each page from the outline: the entries at or before the page,
/// in page order, as a stack by depth ("Chapter 9: Combat › Grappling").
fn headings(outline: &[render::OutlineEntry], pages: usize) -> Vec<Option<String>> {
    let mut entries: Vec<(u32, usize, &render::OutlineEntry)> = outline
        .iter()
        .enumerate()
        .filter_map(|(pos, e)| e.page.map(|p| (p, pos, e)))
        .collect();
    entries.sort_by_key(|(p, pos, _)| (*p, *pos));
    let mut out = Vec::with_capacity(pages);
    let mut stack: Vec<&str> = Vec::new();
    let mut next = entries.into_iter().peekable();
    for n in 0..pages {
        while let Some((_, _, e)) = next.next_if(|(p, _, _)| *p as usize <= n) {
            stack.truncate(e.depth as usize);
            stack.push(e.title.as_str());
        }
        out.push((!stack.is_empty()).then(|| stack.join(" › ")));
    }
    out
}

impl<'a> Worker<'a> {
    /// A worker for `library`, writing `index`, reading PDFs through `renderer` (without
    /// one, PDFs stay queued).
    pub fn new(
        library: &'a ReadOnlyLibrary,
        index: &'a mut TextIndex,
        renderer: Option<&RenderConfig>,
    ) -> Worker<'a> {
        Worker {
            library,
            index,
            source: renderer
                .cloned()
                .map(|r| Box::new(r) as Box<dyn PdfSource + 'a>),
            options: WorkerOptions::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_source(
        library: &'a ReadOnlyLibrary,
        index: &'a mut TextIndex,
        source: Box<dyn PdfSource + 'a>,
    ) -> Worker<'a> {
        Worker {
            library,
            index,
            source: Some(source),
            options: WorkerOptions::default(),
        }
    }

    /// Change the retention and retry times.
    pub fn with_options(mut self, options: WorkerOptions) -> Worker<'a> {
        self.options = options;
        self
    }

    /// Run one pass: reconcile, then read and write every runnable queued document.
    pub fn run(&mut self, sink: &dyn IndexSink, cancel: &AtomicBool) -> Result<IndexReport> {
        let mut report = IndexReport::default();
        sink.progress(IndexProgress {
            phase: IndexPhase::Reconciling,
            done: 0,
            total: 0,
            pages: 0,
            current_path: None,
        });
        let states = self.library.content_states(None)?;
        self.reconcile(&states, &mut report)?;
        let by_hash: HashMap<ContentHash, &ContentState> =
            states.iter().map(|s| (s.hash, s)).collect();
        let todo: Vec<(ContentHash, bool)> = self
            .index
            .conn()
            .prepare(
                "SELECT hash, slow FROM queue WHERE not_before IS NULL OR not_before <= ?1
                 ORDER BY priority, hash",
            )?
            .query_map([now()], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let total = todo.len() as u64;
        let mut changed_any = report.purged > 0;
        for (done, (hash, slow)) in todo.into_iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                report.cancelled = true;
                break;
            }
            let state = by_hash.get(&hash);
            let path = state.map(|s| s.item_title.clone());
            sink.progress(IndexProgress {
                phase: IndexPhase::Reading,
                done: done as u64,
                total,
                pages: report.pages,
                current_path: path,
            });
            let Some(kind) = state.and_then(|s| text_kind(&s.media_type)) else {
                continue;
            };
            if kind == "pdf" && (report.renderer_error.is_some() || self.source.is_none()) {
                report.waiting_for_renderer += 1;
                continue;
            }
            let (read, path) = self.read_verified(&hash, kind, slow, cancel)?;
            let shown = path.unwrap_or_else(|| hash.short(16));
            match read {
                Read::Text(content) => {
                    let written = match content {
                        Content::Pdf(pages, text) => self.write(&hash, pages, &text)?,
                        Content::Sections(sections, kind) => {
                            self.write_sections(&hash, sections, kind)?
                        }
                    };
                    report.indexed += 1;
                    report.pages += written;
                    changed_any = true;
                }
                Read::Gone => {}
                Read::NotLocal => report.not_local += 1,
                Read::Changed => {
                    report.changed += 1;
                    report.errors.push((shown, CHANGED_NOTE.to_owned()));
                    let retry = now() + self.options.changed_retry.as_secs() as i64;
                    self.index
                        .conn()
                        .prepare_cached(
                            "UPDATE queue SET not_before = ?2, note = ?3 WHERE hash = ?1",
                        )?
                        .execute(params![hash, retry, CHANGED_NOTE])?;
                }
                Read::Outcome(result, message) => {
                    if result == "crashed" {
                        report.crashed += 1;
                    } else {
                        report.declined += 1;
                    }
                    report.errors.push((shown, message.clone()));
                    let tx = self.index.conn_mut().transaction()?;
                    tx.prepare_cached(
                        "INSERT INTO outcomes (hash, text_version, result, error, at)
                         VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT(hash) DO UPDATE SET text_version = excluded.text_version,
                           result = excluded.result, error = excluded.error, at = excluded.at",
                    )?
                    .execute(params![
                        hash,
                        TEXT_VERSION,
                        result,
                        message,
                        now()
                    ])?;
                    tx.prepare_cached("DELETE FROM queue WHERE hash = ?1")?
                        .execute([hash])?;
                    tx.commit()?;
                    // Recorded: an EPUB's crash marker can go.
                    attempt::clear(&self.marker(&hash));
                }
                Read::Transient(message) => {
                    report.errors.push((shown, message));
                }
                Read::TimedOut(message) => {
                    report.timed_out += 1;
                    report.errors.push((shown, message));
                    self.index
                        .conn()
                        .prepare_cached("UPDATE queue SET slow = 1 WHERE hash = ?1")?
                        .execute([hash])?;
                }
                Read::Unavailable(message) => {
                    report.waiting_for_renderer += 1;
                    report.renderer_error = Some(message);
                }
                Read::Cancelled => {
                    report.cancelled = true;
                    break;
                }
            }
        }
        if changed_any {
            self.index.engine().maintain(self.index.conn())?;
        }
        report.queued = self
            .index
            .conn()
            .query_row("SELECT count(*) FROM queue", [], |r| r.get(0))?;
        sink.progress(IndexProgress {
            phase: IndexPhase::Done,
            done: total,
            total,
            pages: report.pages,
            current_path: None,
        });
        Ok(report)
    }

    /// §5.1: orphans, the queue and purges from the catalog's current state.
    fn reconcile(&mut self, states: &[ContentState], report: &mut IndexReport) -> Result<()> {
        let conn = self.index.conn();
        let hashes = |sql: &str| -> Result<HashMap<ContentHash, i64>> {
            Ok(conn
                .prepare(sql)?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?)
        };
        let docs = hashes("SELECT hash, text_version FROM docs")?;
        let outcomes = hashes("SELECT hash, text_version FROM outcomes")?;
        let orphans = hashes("SELECT hash, since FROM orphans")?;
        let queued = hashes("SELECT hash, priority FROM queue")?;
        let live: HashSet<ContentHash> =
            states.iter().filter(|s| s.live()).map(|s| s.hash).collect();
        let now = now();
        let wanted: HashMap<ContentHash, (i64, &'static str)> = states
            .iter()
            .filter(|s| s.present > 0 && text_kind(&s.media_type).is_some())
            .filter(|s| outcomes.get(&s.hash).is_none_or(|v| *v < TEXT_VERSION))
            .filter_map(|s| {
                let priority = queue_priority(s, now);
                match docs.get(&s.hash) {
                    None => Some((s.hash, (priority, "new"))),
                    Some(v) if *v < TEXT_VERSION => Some((s.hash, (priority, "text_version"))),
                    Some(_) => None,
                }
            })
            .collect();
        let tx = self.index.conn_mut().transaction()?;
        // Orphans: indexed (or recorded) hashes without a live location.
        for hash in docs.keys().chain(outcomes.keys()) {
            if !live.contains(hash) && !orphans.contains_key(hash) {
                tx.prepare_cached("INSERT OR IGNORE INTO orphans (hash, since) VALUES (?1, ?2)")?
                    .execute(params![hash, now])?;
                report.orphaned += 1;
            }
        }
        for hash in orphans.keys().filter(|h| live.contains(*h)) {
            tx.prepare_cached("DELETE FROM orphans WHERE hash = ?1")?
                .execute([hash])?;
            report.recovered += 1;
        }
        // The queue: exactly the wanted hashes (keeping not_before and slow marks).
        for hash in queued.keys().filter(|h| !wanted.contains_key(*h)) {
            tx.prepare_cached("DELETE FROM queue WHERE hash = ?1")?
                .execute([hash])?;
        }
        for (hash, (priority, reason)) in &wanted {
            tx.prepare_cached(
                "INSERT INTO queue (hash, priority, reason) VALUES (?1, ?2, ?3)
                 ON CONFLICT(hash) DO UPDATE SET priority = excluded.priority,
                   reason = excluded.reason",
            )?
            .execute(params![hash, priority, reason])?;
        }
        tx.commit()?;
        // Purge what has been orphaned for longer than the retention period.
        let cutoff = now - self.options.retention.as_secs() as i64;
        let expired: Vec<ContentHash> = self
            .index
            .conn()
            .prepare("SELECT hash FROM orphans WHERE since <= ?1")?
            .query_map([cutoff], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for hash in expired {
            if !live.contains(&hash) {
                self.index.purge(&hash)?;
                report.purged += 1;
            }
        }
        Ok(())
    }

    /// The "attempting" marker of reading `hash` in this process (EPUB, text).
    fn marker(&self, hash: &ContentHash) -> PathBuf {
        self.index
            .folder()
            .path
            .join(ATTEMPTS_DIR)
            .join(format!("{}.attempt", hash.to_hex()))
    }

    /// §5.3: read `hash` (a file of `kind`, [`text_kind`]) from a present location
    /// that is verified before and after. Returns the outcome and the catalog path it
    /// was read from.
    fn read_verified(
        &self,
        hash: &ContentHash,
        kind: &'static str,
        slow: bool,
        cancel: &AtomicBool,
    ) -> Result<(Read, Option<String>)> {
        let locations = match self.library.locations_by_hash(hash) {
            Ok(locations) => locations,
            Err(Error::HashNotFound(_)) => return Ok((Read::Gone, None)),
            Err(e) => return Err(e),
        };
        let mut result = (Read::Gone, None);
        for loc in locations.iter().filter(|l| l.state == "present") {
            let abs: PathBuf = crate::filing::fsops::abs_path(self.library.roots(), &loc.disk_path);
            let shown = Some(loc.path.clone());
            // On this computer? Checked from metadata only (never downloads).
            if cloud::ensure_local(&abs).is_err() {
                result = (Read::NotLocal, shown);
                continue;
            }
            if !stat_matches(&abs, loc) {
                result = (Read::Changed, shown);
                continue;
            }
            let read = if kind == "pdf" {
                self.read_pdf(&abs, loc, hash, slow, cancel)
            } else {
                self.read_sections(&abs, loc, hash, kind, cancel)
            };
            match read {
                // Another present location of the same hash may still be the content.
                Read::Changed | Read::NotLocal => result = (read, shown),
                read => return Ok((read, shown)),
            }
        }
        Ok(result)
    }

    /// A PDF's pages by the helper (stat already checked).
    fn read_pdf(
        &self,
        abs: &Path,
        loc: &LocationInfo,
        hash: &ContentHash,
        slow: bool,
        cancel: &AtomicBool,
    ) -> Read {
        let source = self.source.as_deref().expect("checked by the caller");
        // Right before the helper gets the path (C13).
        if cloud::ensure_local(abs).is_err() {
            return Read::NotLocal;
        }
        let timeout = source.timeout() * if slow { 4 } else { 1 };
        let mut pages = Vec::new();
        let outcome = source.read(abs, timeout, &mut |page| {
            if cancel.load(Ordering::Relaxed) {
                return ControlFlow::Break(());
            }
            pages.push(page);
            ControlFlow::Continue(())
        });
        match outcome {
            TextOutcome::Done(text) => match verify_after(abs, loc, hash) {
                Read::Outcome(..) => Read::Text(Content::Pdf(pages, text)),
                other => other,
            },
            // An outcome is recorded only for the content the queue names.
            TextOutcome::Declined(_) | TextOutcome::Crashed(_)
                if !matches!(verify_after(abs, loc, hash), Read::Outcome(..)) =>
            {
                Read::Changed
            }
            TextOutcome::Declined(why) => Read::Outcome("declined", why),
            TextOutcome::Crashed(why) => Read::Outcome("crashed", why),
            TextOutcome::TimedOut(why) => Read::TimedOut(why),
            TextOutcome::Unavailable(why) => Read::Unavailable(why),
            TextOutcome::Cancelled => Read::Cancelled,
        }
    }

    /// An EPUB's or text file's sections, read in this process (stat already checked):
    /// opened only if it is on this computer, inside an "attempting" marker.
    fn read_sections(
        &self,
        abs: &Path,
        loc: &LocationInfo,
        hash: &ContentHash,
        kind: &'static str,
        cancel: &AtomicBool,
    ) -> Read {
        let guard = match attempt::begin(&self.marker(hash), TEXT_VERSION) {
            attempt::Begin::Go(guard) => guard,
            attempt::Begin::Crashed => {
                return Read::Outcome(
                    "crashed",
                    "skipped: reading this file stopped Archivist before".to_owned(),
                )
            }
        };
        let file = match cloud::open_local(abs) {
            Ok(file) => file,
            Err(e) if cloud::is_not_local(&e) => return Read::NotLocal,
            Err(e) => return Read::Transient(e.to_string()),
        };
        let result = match kind {
            "epub" => sections::epub_sections(file, cancel),
            "html" => sections::text_sections(file, true).map(Some),
            _ => sections::text_sections(file, false).map(Some),
        };
        drop(guard);
        let stored = if kind == "epub" { "epub" } else { "text" };
        match result {
            Ok(None) => Read::Cancelled,
            Ok(Some(found)) => match verify_after(abs, loc, hash) {
                Read::Outcome(..) => Read::Text(Content::Sections(found, stored)),
                other => other,
            },
            Err(ReadError::Bad(why)) => match verify_after(abs, loc, hash) {
                Read::Outcome(..) => Read::Outcome("declined", why),
                other => other,
            },
            Err(ReadError::Io(e)) if cloud::is_not_local(&e) => Read::NotLocal,
            Err(ReadError::Io(e)) => Read::Transient(e.to_string()),
        }
    }

    /// Write one EPUB or text file's sections; returns their count.
    fn write_sections(
        &mut self,
        hash: &ContentHash,
        found: Sections,
        kind: &'static str,
    ) -> Result<u64> {
        let units: Vec<NewUnit> = found
            .sections
            .into_iter()
            .enumerate()
            .map(|(n, s)| NewUnit {
                n: n as u32,
                label: None,
                heading: s.heading,
                text: s.text,
                needs_ocr: false,
                quality_ok: s.quality_ok,
                running: Vec::new(),
                spine: Some(s.spine),
                char_from: Some(s.char_from),
                char_to: Some(s.char_to),
            })
            .collect();
        let count = units.len() as u64;
        self.index.write_doc(&NewDoc {
            hash: *hash,
            kind,
            text_version: TEXT_VERSION,
            lang: found.lang,
            watermark_lines: 0,
            units,
            outline: found.outline,
        })?;
        Ok(count)
    }

    /// Clean and write one document; returns its page count.
    fn write(&mut self, hash: &ContentHash, pages: Vec<TextPage>, text: &PdfText) -> Result<u64> {
        let raw: Vec<String> = pages.iter().map(|p| p.text.clone()).collect();
        let cleaned = clean::clean_document(&raw);
        let heads = headings(&text.outline, pages.len());
        let units: Vec<NewUnit> = pages
            .into_iter()
            .zip(cleaned.pages)
            .zip(heads)
            .map(|((page, clean), heading)| NewUnit {
                n: page.page,
                label: page.label,
                heading,
                text: clean.text,
                needs_ocr: clean.needs_ocr,
                quality_ok: clean.quality_ok,
                running: clean.running,
                ..NewUnit::default()
            })
            .collect();
        let count = units.len() as u64;
        let doc = NewDoc {
            hash: *hash,
            kind: "pdf",
            text_version: TEXT_VERSION,
            // English is the only stemmer (Q7).
            lang: None,

            watermark_lines: cleaned.watermark_lines,
            units,
            outline: text
                .outline
                .iter()
                .map(|e| (e.depth, clean::normalize(&e.title), e.page))
                .collect(),
        };
        self.index.write_doc(&doc)?;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_follow_the_outline() {
        let e = |title: &str, depth, page| render::OutlineEntry {
            title: title.into(),
            depth,
            page,
        };
        let outline = [
            e("Intro", 0, Some(0)),
            e("Combat", 0, Some(2)),
            e("Grappling", 1, Some(3)),
            e("Nowhere", 1, None),
            e("Magic", 0, Some(5)),
        ];
        let h = headings(&outline, 6);
        assert_eq!(h[0].as_deref(), Some("Intro"));
        assert_eq!(h[1].as_deref(), Some("Intro"));
        assert_eq!(h[3].as_deref(), Some("Combat › Grappling"));
        assert_eq!(h[4].as_deref(), Some("Combat › Grappling"));
        assert_eq!(h[5].as_deref(), Some("Magic"));
        assert_eq!(headings(&[], 2), vec![None, None]);
    }
}
