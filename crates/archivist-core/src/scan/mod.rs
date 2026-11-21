//! Scanning: walk the library, hash new or changed files, and reconcile the catalog
//! (design §4.1). Identity is the BLAKE3 hash of the content, so renames, moves and
//! duplicates fall out of the data model; a stat cache keeps rescans cheap.
//!
//! Scans are incremental and resumable: results are committed in batches, so a
//! cancelled scan keeps everything hashed so far and the next scan picks up from there.

pub(crate) mod hasher;
pub(crate) mod platform;
mod record;
pub(crate) mod walk;

use crate::{catalog::Catalog, library::ScanConfig, Error, Result};
use rayon::prelude::*;
pub(crate) use record::title_from_path;
use record::Recorder;
use serde::Serialize;
use std::{
    collections::HashSet,
    path::Path,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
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
    /// Files actually read and hashed (stat-cache misses).
    pub hashed: usize,
    /// `(path, message)` for files that could not be read; they do not abort the scan.
    pub errors: Vec<(String, String)>,
    /// The scan was cancelled; results so far are saved and missing files not marked.
    pub cancelled: bool,
    /// Items whose decisions were restored from sidecars (first scan of a catalog).
    pub restored: usize,
    /// More than half of the known files (and at least [`MASS_VANISH_MIN`]) vanished at
    /// once, which usually means a drive or share is not mounted: they were *not*
    /// marked missing. Ask the user, then rescan with
    /// [`crate::Library::scan_confirm_missing`] if they really are gone.
    pub suspicious_vanish: bool,
    /// Known files not found in this scan (whether marked missing or not).
    pub vanished: usize,
}

/// Smallest number of vanished files that can trigger
/// [`ScanReport::suspicious_vanish`].
pub const MASS_VANISH_MIN: usize = 20;

/// Check that the `[scan]` rules compile (valid ignore globs).
pub fn validate_config(config: &ScanConfig) -> Result<()> {
    Filter::new(config).map(|_| ())
}

/// Scan `root` into `catalog` using the `[scan]` rules from `library.toml`.
///
/// `cancel` is polled throughout; share an `Arc<AtomicBool>` with the caller and set it
/// to stop early. Usually called through [`crate::Library::scan`].
pub fn scan(
    catalog: &mut Catalog,
    root: &Path,
    config: &ScanConfig,
    progress: &dyn ProgressSink,
    cancel: &AtomicBool,
    allow_vanish: bool,
) -> Result<ScanReport> {
    let filter = Filter::new(config)?;
    if !root.is_dir() {
        return Err(Error::NotDirectory(root.to_owned()));
    }
    let walked = walk::walk(root, &filter, progress, cancel);
    if let Some(message) = walked.root_error {
        return Err(Error::Io(std::io::Error::other(format!(
            "the library folder {} cannot be read: {message}",
            root.display()
        ))));
    }
    let mut report = ScanReport {
        errors: walked.errors,
        cancelled: walked.cancelled,
        ..ScanReport::default()
    };
    if report.cancelled {
        return Ok(report);
    }

    let on_disk: HashSet<String> = walked.files.iter().map(|f| f.rel.clone()).collect();
    let cache = record::load_locations(catalog.conn())?;
    let mut recorder = Recorder::new(cache, &on_disk, &walked.unreadable_dirs, &mut report);

    // Split into stat-cache hits, placeholders and files that need hashing.
    let mut to_hash: Vec<&FileEntry> = Vec::new();
    {
        let tx = catalog.conn_mut().transaction()?;
        for file in &walked.files {
            let cached = recorder.cache.get(&file.rel);
            let hit = cached.is_some_and(|c| c.hash.is_some() && c.stat_matches(file));
            // Placeholders first: a dehydrated file keeps its stat but has no content
            // on disk, so it must not count as present.
            if file.placeholder {
                recorder.record_pending(&tx, file)?;
            } else if hit {
                recorder.record_unchanged(&tx, file)?;
            } else {
                to_hash.push(file);
            }
        }
        recorder.flush_fts(&tx)?;
        tx.commit()?;
    }

    let total = to_hash.len() as u64;
    let done = AtomicU64::new(0);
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
                let result = hasher::hash_file(&file.abs);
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
        tx.commit()?;
    }

    if cancel.load(Ordering::Relaxed) {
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
    recorder.mark_missing(&tx, allow_vanish)?;
    recorder.flush_fts(&tx)?;
    tx.commit()?;
    Ok(report)
}
