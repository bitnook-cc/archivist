//! Scanning: walk the library, hash new or changed files, and reconcile the catalog
//! (design §4.1). Identity is the BLAKE3 hash of the content, so renames, moves and
//! duplicates fall out of the data model; a stat cache keeps rescans cheap.
//!
//! Scans are incremental and resumable: results are committed in batches, so a
//! cancelled scan keeps everything hashed so far and the next scan picks up from there.

pub mod changes;
pub(crate) mod hasher;
pub(crate) mod platform;
mod record;
pub(crate) mod walk;

use crate::{
    catalog::Catalog, folders::Roots, hash::ContentHash, library::ScanConfig, video::Shelf, Error,
    Result,
};
use hasher::Hashed;
use rayon::prelude::*;
pub(crate) use record::title_from_path;
use record::Recorder;
use rusqlite::OptionalExtension;
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Instant,
};
use walk::{FileEntry, Filter};

/// Files hashed and committed per batch (one transaction each).
const BATCH: usize = 256;

/// Stage of a running scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanPhase {
    /// Listing files; `total` is not known yet (0).
    Walking,
    /// Hashing new or changed files; `done`/`total` count files to hash.
    Hashing,
    /// Marking vanished paths missing and finishing up.
    Finishing,
}

/// A progress update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScanProgress {
    pub phase: ScanPhase,
    pub done: u64,
    /// 0 when unknown.
    pub total: u64,
    pub current_path: Option<String>,
}

/// Receives progress updates. Called from worker threads, hence `Sync`.
pub trait ProgressSink: Sync {
    /// Handle one update; keep it cheap (it may be called once per file).
    fn progress(&self, update: ScanProgress);
}

impl<F: Fn(ScanProgress) + Sync> ProgressSink for F {
    fn progress(&self, update: ScanProgress) {
        self(update)
    }
}

/// A [`ProgressSink`] that ignores everything.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoProgress;

impl ProgressSink for NoProgress {
    fn progress(&self, _update: ScanProgress) {}
}

/// What a scan found and did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ScanReport {
    /// New paths with content the catalog did not have (or no longer had anywhere).
    pub added: usize,
    /// Known paths no longer on disk, now marked missing.
    pub removed: usize,
    /// New paths whose content's previous path vanished (rename or move).
    pub renamed: usize,
    /// Known paths whose content changed (new blob superseding the old one).
    pub changed: usize,
    /// Known paths with the same content as before.
    pub unchanged: usize,
    /// New paths whose content is already present at another path.
    pub duplicates: usize,
    /// Cloud placeholders recorded without content.
    pub pending: usize,
    /// Online-only files (placeholders) whose content was never read: they stand in
    /// the library as placeholder items until they are downloaded. Counted among
    /// `pending`.
    pub online_only: usize,
    /// The first [`ONLINE_ONLY_PATHS`] of those, in path order.
    pub online_only_paths: Vec<String>,
    /// Online-only files read for the first time: their placeholder items now have
    /// content (or were merged into the item that already had it).
    pub hydrated: usize,
    /// Files actually read and hashed (stat-cache misses).
    pub hashed: usize,
    /// `(path, message)` for files that could not be read; they do not abort the scan.
    pub errors: Vec<(String, String)>,
    /// The scan was cancelled; results so far are saved and missing files not marked.
    pub cancelled: bool,
    /// More than half of the known files (and at least [`MASS_VANISH_MIN`]) vanished at
    /// once, which usually means a drive or share is not mounted: they were *not*
    /// marked missing. Ask the user, then rescan with
    /// [`crate::Library::scan_confirm_missing`] if they really are gone.
    pub suspicious_vanish: bool,
    /// Known files not found in this scan (whether marked missing or not).
    pub vanished: usize,
    /// Known paths the current `[scan]` rules no longer include (narrowed extensions,
    /// a new ignore glob): marked excluded, not missing. Their items keep every
    /// decision; an item with excluded paths only is hidden from lists and counts until
    /// the rule is removed (review C29).
    pub excluded: usize,
    /// Zero-length files found and left out of the catalog.
    pub skipped_empty: usize,
    /// Files sitting at a filing temporary name (`.archivist-<id>-<n>.tmp`), left by an
    /// interrupted Organize: not cataloged (they are dotfiles) but listed here so the
    /// user can resume or roll back the plan, or move them by hand.
    pub parked: Vec<String>,
    /// Additional folders of the library that are not there now (names): their files were
    /// left as they were (see [`crate::folders`]).
    pub unavailable_folders: Vec<String>,
}

/// A vanished location: path, content and file key.
type Vanished = (String, ContentHash, Option<String>);

/// Most paths listed in [`ScanReport::online_only_paths`].
pub const ONLINE_ONLY_PATHS: usize = 50;

/// Vanished locations by stat, to recognize renamed files without reading them.
struct MovedIndex {
    /// (size, mtime) → vanished paths with a known hash and their file keys.
    vanished: HashMap<(u64, i64), Vec<Vanished>>,
    /// New paths (not in the catalog) per (size, mtime).
    new_paths: HashMap<(u64, i64), usize>,
    /// (size, mtime) → vanished placeholder paths that were never read, with their
    /// placeholder items.
    vanished_placeholders: HashMap<(u64, i64), Vec<(String, i64)>>,
    /// New placeholder paths per (size, mtime).
    new_placeholders: HashMap<(u64, i64), usize>,
}

impl MovedIndex {
    fn new(recorder: &Recorder<'_>, files: &[FileEntry]) -> MovedIndex {
        let mut vanished: HashMap<(u64, i64), Vec<Vanished>> = HashMap::new();
        let mut vanished_placeholders: HashMap<(u64, i64), Vec<(String, i64)>> = HashMap::new();
        for (path, cached) in &recorder.cache {
            // Excluded paths are never walked: they did not vanish (review C29).
            if recorder.on_disk.contains(path)
                || recorder.under_unreadable(path)
                || cached.state == record::EXCLUDED
            {
                continue;
            }
            if let (None, Some(item)) = (cached.hash, cached.item_id) {
                vanished_placeholders
                    .entry((cached.size, cached.mtime))
                    .or_default()
                    .push((path.clone(), item));
                continue;
            }
            let Some(hash) = cached.hash else { continue };
            if cached.state == record::PENDING {
                continue;
            }
            vanished
                .entry((cached.size, cached.mtime))
                .or_default()
                .push((path.clone(), hash, cached.file_key.clone()));
        }
        let mut new_paths: HashMap<(u64, i64), usize> = HashMap::new();
        let mut new_placeholders: HashMap<(u64, i64), usize> = HashMap::new();
        for file in files {
            if recorder.cache.contains_key(&file.rel) {
                continue;
            }
            let counts = if file.placeholder {
                &mut new_placeholders
            } else {
                &mut new_paths
            };
            *counts.entry((file.size, file.mtime)).or_default() += 1;
        }
        MovedIndex {
            vanished,
            new_paths,
            vanished_placeholders,
            new_placeholders,
        }
    }

    /// A new placeholder `file` that is a never-read placeholder moved or renamed while
    /// online-only: exactly one vanished placeholder and one new one share its size and
    /// mtime. Returns the old path and its placeholder item.
    fn take_placeholder(&mut self, file: &FileEntry) -> Option<(String, i64)> {
        let stat = (file.size, file.mtime);
        let candidates = self.vanished_placeholders.get_mut(&stat)?;
        if candidates.len() != 1 || self.new_placeholders.get(&stat) != Some(&1) {
            return None;
        }
        candidates.pop()
    }

    /// The known content of `file` if exactly one vanished location matches it: same
    /// size and mtime, and the same file key when both have one. Without file keys,
    /// only when no other new file has that stat either.
    fn take(&mut self, conn: &rusqlite::Connection, file: &FileEntry) -> Result<Option<Hashed>> {
        let stat = (file.size, file.mtime);
        let Some(candidates) = self.vanished.get_mut(&stat) else {
            return Ok(None);
        };
        let keyed: Vec<usize> = match &file.file_key {
            Some(key) => candidates
                .iter()
                .enumerate()
                .filter(|(_, c)| {
                    c.2.as_deref()
                        .is_some_and(|k| platform::same_file_key(k, key))
                })
                .map(|(i, _)| i)
                .collect(),
            None => Vec::new(),
        };
        let index = match keyed.as_slice() {
            [i] => *i,
            [] if candidates.len() == 1
                && self.new_paths.get(&stat) == Some(&1)
                && (file.file_key.is_none() || candidates[0].2.is_none()) =>
            {
                0
            }
            _ => return Ok(None),
        };
        let (_, hash, _) = candidates.remove(index);
        let media_type: Option<String> = conn
            .prepare_cached("SELECT media_type FROM blobs WHERE hash = ?1")?
            .query_row([hash], |r| r.get(0))
            .optional()?;
        Ok(media_type.map(|media_type| Hashed {
            hash,
            size: file.size,
            media_type,
        }))
    }
}

/// Smallest number of vanished files that can trigger
/// [`ScanReport::suspicious_vanish`].
pub const MASS_VANISH_MIN: usize = 20;

/// Check that the `[scan]` rules compile (valid ignore globs).
pub fn validate_config(config: &ScanConfig) -> Result<()> {
    Filter::new(config).map(|_| ())
}

/// Scan the library's folders into `catalog` using the `[scan]` rules from `library.toml`.
///
/// `cancel` is polled throughout; share an `Arc<AtomicBool>` with the caller and set it
/// to stop early. Usually called through [`crate::Library::scan`]. In a library of videos
/// (`shelf`) what belongs to a video joins it as the scan goes.
pub fn scan(
    catalog: &mut Catalog,
    roots: &Roots,
    config: &ScanConfig,
    progress: &dyn ProgressSink,
    cancel: &AtomicBool,
    allow_vanish: bool,
    shelf: Option<Shelf>,
) -> Result<ScanReport> {
    let filter = Filter::new(config)?;
    let root = roots.main();
    if !root.is_dir() {
        return Err(Error::NotDirectory(root.to_owned()));
    }
    let walked = walk::walk(roots, &filter, progress, cancel);
    if let Some(message) = walked.root_error {
        return Err(Error::Io(std::io::Error::other(format!(
            "the library folder {} cannot be read: {message}",
            root.display()
        ))));
    }
    let mut report = ScanReport {
        errors: walked.errors,
        cancelled: walked.cancelled,
        skipped_empty: walked.skipped_empty,
        parked: walked.parked,
        unavailable_folders: walked.unavailable_folders,
        ..ScanReport::default()
    };
    if report.cancelled {
        return Ok(report);
    }

    let on_disk: HashSet<String> = walked.files.iter().map(|f| f.rel.clone()).collect();
    let cache = record::load_locations(catalog.conn())?;
    let mut recorder = Recorder::new(cache, &on_disk, &walked.unreadable_dirs, &mut report);
    let mut moved = MovedIndex::new(&recorder, &walked.files);

    // Split into stat-cache hits, placeholders, renamed files whose content is known
    // and files that need hashing.
    let mut to_hash: Vec<&FileEntry> = Vec::new();
    {
        let tx = catalog.conn_mut().transaction()?;
        for (i, file) in walked.files.iter().enumerate() {
            // Each file is recorded on its own, so a cancel here keeps what is done (a
            // cloud folder can hold many thousands of placeholders).
            if i % BATCH == 0 && cancel.load(Ordering::Relaxed) {
                break;
            }
            let cached = recorder.cache.get(&file.rel);
            let hit = cached.is_some_and(|c| c.hash.is_some() && c.stat_matches(file));
            // Placeholders first: a dehydrated file keeps its stat but has no content
            // on disk, so it must not count as present.
            if file.placeholder {
                match cached
                    .is_none()
                    .then(|| moved.take_placeholder(file))
                    .flatten()
                {
                    Some((old, item)) => recorder.record_pending_moved(&tx, file, &old, item)?,
                    None => recorder.record_pending(&tx, file)?,
                }
            } else if hit {
                recorder.record_unchanged(&tx, file)?;
            } else if let Some(hashed) = cached
                .is_none()
                .then(|| moved.take(&tx, file))
                .transpose()?
                .flatten()
            {
                // A new path with the stat of a vanished one: a rename or move
                // (review C12). Its content is known, so it is not read again.
                recorder.record_hashed(&tx, file, &hashed)?;
            } else {
                to_hash.push(file);
            }
        }
        recorder.flush_fts(&tx)?;
        tx.commit()?;
    }

    let total = to_hash.len() as u64;
    let done = AtomicU64::new(0);
    // Grouping looks at the whole library, so it may take a tenth of the time at most.
    let mut group_after = Instant::now();
    for batch in to_hash.chunks(BATCH) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let results: Vec<_> = batch
            .par_iter()
            .map(|file| {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                // Cancel is also checked between chunks of a large file.
                let result = match hasher::hash_file_until(&file.abs, cancel) {
                    Ok(None) => return None,
                    Ok(Some(hashed)) => Ok(hashed),
                    Err(e) => Err(e),
                };
                progress.progress(ScanProgress {
                    phase: ScanPhase::Hashing,
                    done: done.fetch_add(1, Ordering::Relaxed) + 1,
                    total,
                    current_path: Some(file.rel.clone()),
                });
                Some((*file, result))
            })
            .collect();

        let tx = catalog.conn_mut().transaction()?;
        for (file, result) in results.into_iter().flatten() {
            match result {
                Ok(hashed) => {
                    recorder.report.hashed += 1;
                    recorder.record_hashed(&tx, file, &hashed)?;
                }
                Err(e) => recorder
                    .report
                    .errors
                    .push((file.rel.clone(), e.to_string())),
            }
        }
        recorder.flush_fts(&tx)?;
        if let Some(shelf) = shelf.filter(|_| Instant::now() >= group_after) {
            let started = Instant::now();
            crate::analyze::group_videos(&tx, shelf)?;
            group_after = Instant::now() + started.elapsed() * 10;
        }
        tx.commit()?;
    }

    if cancel.load(Ordering::Relaxed) {
        // Held-back content changes are not recorded: their stat no longer matches, so
        // the next scan hashes them again.
        recorder.report.cancelled = true;
        return Ok(report);
    }

    progress.progress(ScanProgress {
        phase: ScanPhase::Finishing,
        done: 0,
        total: 0,
        current_path: None,
    });
    let tx = catalog.conn_mut().transaction()?;
    recorder.record_deferred(&tx)?;
    recorder.mark_missing(&tx, allow_vanish, &|rel| {
        walk::excluded(roots, &filter, rel)
    })?;
    recorder.flush_fts(&tx)?;
    if let Some(shelf) = shelf {
        crate::analyze::group_videos(&tx, shelf)?;
    }
    tx.commit()?;
    Ok(report)
}
