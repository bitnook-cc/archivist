//! Applying, undoing, resuming and rolling back filing plans (design §8, steps 3–5).
//!
//! Every operation is driven by a journal ([`crate::journal`]) that is written and
//! synced before the first file is touched. Each move verifies the source (stat cache,
//! else a rehash against the expected hash), renames without ever replacing a file
//! (copy + verify + delete across volumes), and updates the catalog row in the same
//! step; the journal is flushed every [`FLUSH_EVERY`] moves and at the end. After a
//! crash, the journal stays `applying`/`undoing`: [`resume`] finishes the operation,
//! [`rollback`] reverses what was done. Both first reconcile entries whose move
//! happened on disk but was not yet recorded.

pub mod fsops;

use crate::{
    catalog::{self, Catalog},
    hash::ContentHash,
    journal::{self, Entry, EntryState, Journal, JournalItem, JournalState, JOURNAL_FORMAT},
    library::{FilingMode, Library},
    plan::{order_steps, parent_of, Plan},
    scan::{hasher, platform, walk::mtime_nanos, NoProgress},
    Error, Result,
};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

/// Journal flush interval, in moves.
pub const FLUSH_EVERY: usize = 32;

/// A progress update while applying or undoing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FilingProgress {
    pub done: u64,
    pub total: u64,
    /// Target of the move in progress.
    pub current_path: Option<String>,
}

/// Receives filing progress.
pub trait FilingSink {
    fn progress(&self, update: FilingProgress);
}

impl<F: Fn(FilingProgress)> FilingSink for F {
    fn progress(&self, update: FilingProgress) {
        self(update)
    }
}

impl FilingSink for NoProgress {
    fn progress(&self, _update: FilingProgress) {}
}

/// What an apply, undo, resume or rollback did.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct FilingReport {
    pub journal_id: String,
    /// Journal state afterwards (`None` only for an empty report).
    pub state: Option<JournalState>,
    /// Files moved to their new path in this run.
    pub moved: usize,
    /// Files moved back in this run.
    pub restored: usize,
    /// `(path, message)` for moves that failed; other moves went ahead.
    pub failed: Vec<(String, String)>,
    /// Items now `filed`.
    pub items_filed: usize,
    /// Items whose status was restored by an undo.
    pub items_restored: usize,
    /// Folders removed because they were left empty.
    pub folders_removed: Vec<String>,
    /// Stopped early; the journal stays pending and can be resumed.
    pub cancelled: bool,
}

#[cfg(test)]
thread_local! {
    /// Test hook: simulate a crash right after this many files were moved on disk
    /// (before the catalog and the journal record it).
    pub(crate) static CRASH_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

fn crash_point() -> Result<()> {
    #[cfg(test)]
    {
        let crash = CRASH_AFTER.with(|c| match c.get() {
            Some(0) => true,
            Some(n) => {
                c.set(Some(n - 1));
                false
            }
            None => false,
        });
        if crash {
            CRASH_AFTER.with(|c| c.set(None));
            return Err(Error::Io(std::io::Error::other("simulated crash")));
        }
    }
    Ok(())
}

/// Whether `path` is a temporary name made by [`crate::plan`] (`.archivist-<id>-<n>.tmp`).
pub(crate) fn is_temp_name(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.starts_with(".archivist-") && name.ends_with(".tmp")
}

/// Context for one run.
struct Ctx<'a> {
    root: PathBuf,
    meta: PathBuf,
    catalog: &'a mut Catalog,
}

fn root_of(library: &Library) -> PathBuf {
    std::path::absolute(library.root()).unwrap_or_else(|_| library.root().to_owned())
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(fsops::long_path(path)).is_ok()
}

/// Whether the file at `abs` holds `expected`: the stat of the catalog row at
/// `catalog_path` matches (cheap), else a rehash.
fn verify(catalog: &Catalog, abs: &Path, catalog_path: &str, expected: ContentHash) -> bool {
    let Ok(metadata) = fs::metadata(fsops::long_path(abs)) else {
        return false;
    };
    let row: Option<(Option<ContentHash>, u64, i64, Option<String>)> = catalog
        .conn()
        .prepare_cached("SELECT hash, size, mtime, file_key FROM locations WHERE path = ?1")
        .and_then(|mut s| {
            s.query_row([catalog_path], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()
        })
        .ok()
        .flatten();
    if let Some((Some(hash), size, mtime, key)) = row {
        let key_matches = match (key, platform::file_key(&fsops::long_path(abs), &metadata)) {
            (Some(a), Some(b)) => platform::same_file_key(&a, &b),
            _ => true,
        };
        if hash == expected
            && size == metadata.len()
            && mtime == mtime_nanos(&metadata)
            && key_matches
        {
            return true;
        }
    }
    hasher::hash_file(&fsops::long_path(abs)).is_ok_and(|h| h.hash == expected)
}

/// Point the catalog row of `hash` at `from` to `to` (with the new stat), creating it
/// if needed, and refresh the owning item's search text.
fn catalog_move(
    catalog: &mut Catalog,
    root: &Path,
    from: &str,
    to: &str,
    to_disk: Option<&str>,
    hash: ContentHash,
) -> Result<()> {
    let abs = fsops::abs_path(root, to_disk.unwrap_or(to));
    let metadata = fs::metadata(fsops::long_path(&abs))?;
    let (size, mtime, key) = (
        metadata.len(),
        mtime_nanos(&metadata),
        platform::file_key(&fsops::long_path(&abs), &metadata),
    );
    let tx = catalog.conn_mut().transaction()?;
    if from != to {
        tx.execute("DELETE FROM locations WHERE path = ?1", [to])?;
    }
    let updated = tx.execute(
        "UPDATE locations SET path = ?2, disk_path = ?3, size = ?4, mtime = ?5,
           file_key = ?6, state = 'present', hash = ?7
         WHERE path = ?1",
        params![from, to, to_disk, size, mtime, key, hash],
    )?;
    if updated == 0 {
        tx.execute(
            "INSERT INTO locations(path, hash, size, mtime, file_key, state, disk_path)
             VALUES (?1, ?2, ?3, ?4, ?5, 'present', ?6)
             ON CONFLICT(path) DO UPDATE SET hash = excluded.hash, size = excluded.size,
               mtime = excluded.mtime, file_key = excluded.file_key, state = 'present',
               disk_path = excluded.disk_path",
            params![to, hash, size, mtime, key, to_disk],
        )?;
    }
    let item: Option<Option<i64>> = tx
        .query_row("SELECT item_id FROM blobs WHERE hash = ?1", [hash], |r| {
            r.get(0)
        })
        .optional()?;
    if let Some(Some(item)) = item {
        catalog::refresh_fts(&tx, [item])?;
    }
    tx.commit()?;
    Ok(())
}

/// The two ends of a transfer.
struct Ends<'a> {
    /// Catalog path and on-disk spelling of the source.
    src: &'a str,
    src_disk: &'a str,
    /// Catalog path and on-disk spelling (if different) of the target.
    dst: &'a str,
    dst_disk: Option<&'a str>,
}

fn forward_ends(e: &Entry) -> Ends<'_> {
    Ends {
        src: &e.from,
        src_disk: e.from_disk.as_deref().unwrap_or(&e.from),
        dst: &e.to,
        dst_disk: None,
    }
}

fn reverse_ends(e: &Entry) -> Ends<'_> {
    Ends {
        src: &e.to,
        src_disk: &e.to,
        dst: &e.from,
        dst_disk: e.from_disk.as_deref(),
    }
}

/// Move one file. `Ok(Err(message))` is a failed entry; `Err` is fatal (catalog).
fn transfer(
    ctx: &mut Ctx<'_>,
    ends: &Ends<'_>,
    hash: ContentHash,
    resuming: bool,
) -> Result<std::result::Result<(), String>> {
    let src = fsops::abs_path(&ctx.root, ends.src_disk);
    let dst = fsops::abs_path(&ctx.root, ends.dst_disk.unwrap_or(ends.dst));
    let src_exists = exists(&src);
    let dst_exists = exists(&dst) && !same_file(&src, &dst);
    if !src_exists {
        if resuming && dst_exists && verify(ctx.catalog, &dst, ends.src, hash) {
            // Moved on disk before an interruption; record it.
            catalog_move(
                ctx.catalog,
                &ctx.root,
                ends.src,
                ends.dst,
                ends.dst_disk,
                hash,
            )?;
            return Ok(Ok(()));
        }
        return Ok(Err(format!("{} is no longer there", ends.src)));
    }
    if !verify(ctx.catalog, &src, ends.src, hash) {
        return Ok(Err(format!(
            "{} changed since the last scan; scan again first",
            ends.src
        )));
    }
    if dst_exists {
        if resuming && verify(ctx.catalog, &dst, ends.dst, hash) {
            // An interrupted cross-volume move: the verified copy is in place.
            if let Err(e) = fsops::remove_with_retry(&src) {
                return Ok(Err(fsops::describe(&e)));
            }
            catalog_move(
                ctx.catalog,
                &ctx.root,
                ends.src,
                ends.dst,
                ends.dst_disk,
                hash,
            )?;
            return Ok(Ok(()));
        }
        return Ok(Err(format!("a file already exists at {}", ends.dst)));
    }
    if let Err(message) = fsops::move_file(&src, &dst, hash) {
        return Ok(Err(message));
    }
    crash_point()?;
    catalog_move(
        ctx.catalog,
        &ctx.root,
        ends.src,
        ends.dst,
        ends.dst_disk,
        hash,
    )?;
    Ok(Ok(()))
}

/// Both paths name the same file (a case-only rename on a case-insensitive volume).
fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Record moves that happened on disk but not in the journal (interrupted runs).
fn reconcile(ctx: &mut Ctx<'_>, journal: &mut Journal) -> Result<()> {
    for i in 0..journal.entries.len() {
        let entry = journal.entries[i].clone();
        let (ends, next) = match (journal.state, entry.state) {
            (JournalState::Applying | JournalState::Undoing, EntryState::Pending) => {
                (forward_ends(&entry), EntryState::Done)
            }
            (JournalState::Undoing, EntryState::Done) => (reverse_ends(&entry), EntryState::Undone),
            _ => continue,
        };
        // A file leaves a temporary name only after it got there: the first half must
        // be recorded before the second can be. (On a case-insensitive volume the
        // second half of a case-only rename otherwise "is done" before it started.)
        let first_half_missing = if next == EntryState::Done {
            is_temp_name(&entry.from)
                && journal
                    .entries
                    .iter()
                    .any(|p| p.temp && p.to == entry.from && p.state != EntryState::Done)
        } else {
            is_temp_name(&entry.to)
                && journal
                    .entries
                    .iter()
                    .any(|u| u.temp && u.from == entry.to && u.state != EntryState::Undone)
        };
        if first_half_missing {
            continue;
        }
        let src = fsops::abs_path(&ctx.root, ends.src_disk);
        let dst = fsops::abs_path(&ctx.root, ends.dst_disk.unwrap_or(ends.dst));
        if !exists(&src) && exists(&dst) && verify(ctx.catalog, &dst, ends.src, entry.hash) {
            catalog_move(
                ctx.catalog,
                &ctx.root,
                ends.src,
                ends.dst,
                ends.dst_disk,
                entry.hash,
            )?;
            journal.entries[i].state = next;
            journal.entries[i].error = None;
        }
    }
    Ok(())
}

/// Run the pending entries forward (apply) or the done entries in reverse (undo), then
/// finish: item statuses, empty folders, journal state.
fn run(
    library: &mut Library,
    journal: &mut Journal,
    forward: bool,
    resuming: bool,
    progress: &dyn FilingSink,
    cancel: &AtomicBool,
) -> Result<FilingReport> {
    let root = root_of(library);
    let meta = library.meta_dir();
    let mut ctx = Ctx {
        root,
        meta,
        catalog: library.catalog_mut(),
    };
    if resuming {
        reconcile(&mut ctx, journal)?;
        journal::save(&ctx.meta, journal)?;
    }
    let mut report = FilingReport {
        journal_id: journal.id.clone(),
        ..FilingReport::default()
    };
    let order: Vec<usize> = if forward {
        (0..journal.entries.len())
            .filter(|&i| journal.entries[i].state == EntryState::Pending)
            .collect()
    } else {
        (0..journal.entries.len())
            .rev()
            .filter(|&i| journal.entries[i].state == EntryState::Done)
            .collect()
    };
    let total = order.len() as u64;
    let mut since_flush = 0usize;
    for (n, &i) in order.iter().enumerate() {
        let entry = journal.entries[i].clone();
        // Never stop while a file sits at a temporary name (between the two halves of
        // a case-only rename or a cycle).
        if cancel.load(Ordering::Relaxed) && parked(journal).is_empty() {
            report.cancelled = true;
            break;
        }
        // Apply: the second half of a temporary move only follows a first half that
        // happened (else, on a case-insensitive volume, the untouched source would
        // "verify" as already moved when resuming).
        if forward
            && is_temp_name(&entry.from)
            && journal
                .entries
                .iter()
                .any(|p| p.temp && p.to == entry.from && p.state != EntryState::Done)
        {
            let message = format!("{} was not moved to its temporary name", entry.item_uid);
            journal.entries[i].state = EntryState::Failed;
            journal.entries[i].error = Some(message.clone());
            report.failed.push((entry.from.clone(), message));
            continue;
        }
        // Undo: a park whose file was put back on to its target (`repark_forward`) has
        // nothing at its temporary name to move back.
        if !forward
            && is_temp_name(&entry.to)
            && unpark_of(journal, i).is_some_and(|u| journal.entries[u].state == EntryState::Done)
        {
            continue;
        }
        let ends = if forward {
            forward_ends(&entry)
        } else {
            reverse_ends(&entry)
        };
        progress.progress(FilingProgress {
            done: n as u64,
            total,
            current_path: Some(ends.dst.to_owned()),
        });
        match transfer(&mut ctx, &ends, entry.hash, resuming)? {
            Ok(()) => {
                journal.entries[i].state = if forward {
                    EntryState::Done
                } else {
                    EntryState::Undone
                };
                journal.entries[i].error = None;
                if forward {
                    report.moved += usize::from(!is_temp_name(&entry.to));
                } else {
                    report.restored += usize::from(!is_temp_name(&entry.from));
                }
            }
            Err(message) => {
                if forward {
                    journal.entries[i].state = EntryState::Failed;
                }
                journal.entries[i].error = Some(message.clone());
                report.failed.push((ends.src.to_owned(), message));
                if forward && entry.temp {
                    undo_temp_half(&mut ctx, journal, i)?;
                }
                if !forward && !entry.temp {
                    // Mirror of `undo_temp_half`: a file this undo just parked under a
                    // temporary name goes back to where the plan had put it.
                    repark_forward(&mut ctx, journal)?;
                }
            }
        }
        since_flush += 1;
        if since_flush >= FLUSH_EVERY {
            journal::save(&ctx.meta, journal)?;
            since_flush = 0;
        }
    }
    progress.progress(FilingProgress {
        done: total,
        total,
        current_path: None,
    });
    if report.cancelled {
        journal::save(&ctx.meta, journal)?;
        report.state = Some(journal.state);
        return Ok(report);
    }
    // A file must never be left at a temporary name in a finished journal (the scanner
    // does not catalog dotfiles): try both ways out, else keep the journal pending.
    let stuck = settle_parked(&mut ctx, journal, forward)?;
    if !stuck.is_empty() {
        for path in stuck {
            let message = "left at a temporary name: its original and new paths are both \
                           taken; free one, then resume or roll back"
                .to_owned();
            report.failed.push((path, message));
        }
        journal::save(&ctx.meta, journal)?;
        report.state = Some(journal.state);
        return Ok(report);
    }
    finish(&mut ctx, journal, forward, &mut report)?;
    report.state = Some(journal.state);
    Ok(report)
}

/// A move out of a temporary name failed: put the file back where it was.
fn undo_temp_half(ctx: &mut Ctx<'_>, journal: &mut Journal, failed: usize) -> Result<()> {
    let from = journal.entries[failed].from.clone();
    let Some(j) = (0..failed).rev().find(|&j| {
        let e = &journal.entries[j];
        e.temp && e.to == from && e.state == EntryState::Done
    }) else {
        return Ok(());
    };
    let entry = journal.entries[j].clone();
    if transfer(ctx, &reverse_ends(&entry), entry.hash, false)?.is_ok() {
        journal.entries[j].state = EntryState::Undone;
    }
    Ok(())
}

/// The entry moving a file out of the temporary name entry `park` moved it to.
fn unpark_of(journal: &Journal, park: usize) -> Option<usize> {
    let temp = &journal.entries[park].to;
    journal
        .entries
        .iter()
        .position(|e| e.temp && &e.from == temp)
}

/// Files sitting at a temporary name now: `(park entry, unpark entry)`. A file is
/// parked when the move into the temporary name is done and the move out is not.
pub(crate) fn parked(journal: &Journal) -> Vec<(usize, Option<usize>)> {
    journal
        .entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.temp && is_temp_name(&e.to) && e.state == EntryState::Done)
        .filter_map(|(k, _)| {
            let u = unpark_of(journal, k);
            match u {
                Some(u) if journal.entries[u].state == EntryState::Done => None,
                u => Some((k, u)),
            }
        })
        .collect()
}

/// Move a parked file on to where the plan put it (its unpark entry, forward).
fn finish_unpark(ctx: &mut Ctx<'_>, journal: &mut Journal, u: usize) -> Result<bool> {
    let entry = journal.entries[u].clone();
    if transfer(ctx, &forward_ends(&entry), entry.hash, false)?.is_ok() {
        journal.entries[u].state = EntryState::Done;
        journal.entries[u].error = None;
        return Ok(true);
    }
    Ok(false)
}

/// Move a parked file back to where it came from (its park entry, reversed).
fn reverse_park(ctx: &mut Ctx<'_>, journal: &mut Journal, k: usize) -> Result<bool> {
    let entry = journal.entries[k].clone();
    if transfer(ctx, &reverse_ends(&entry), entry.hash, false)?.is_ok() {
        journal.entries[k].state = EntryState::Undone;
        journal.entries[k].error = None;
        return Ok(true);
    }
    Ok(false)
}

/// An undo step failed: files the undo already parked under a temporary name go back
/// to where the plan had put them, so the plan stays applied there and the undo can be
/// retried.
fn repark_forward(ctx: &mut Ctx<'_>, journal: &mut Journal) -> Result<()> {
    for (_, u) in parked(journal) {
        if let Some(u) = u.filter(|&u| journal.entries[u].state == EntryState::Undone) {
            finish_unpark(ctx, journal, u)?;
        }
    }
    Ok(())
}

/// Get every parked file out of its temporary name: on to its target (preferred when
/// applying) or back to its source (preferred when undoing). Returns the temporary
/// paths still holding a file.
fn settle_parked(ctx: &mut Ctx<'_>, journal: &mut Journal, forward: bool) -> Result<Vec<String>> {
    let mut stuck = Vec::new();
    for (k, u) in parked(journal) {
        let onward = |ctx: &mut Ctx<'_>, journal: &mut Journal| match u {
            Some(u) => finish_unpark(ctx, journal, u),
            None => Ok(false),
        };
        let mut moved = false;
        for onward_first in [forward, !forward] {
            moved = if onward_first {
                onward(ctx, journal)?
            } else {
                reverse_park(ctx, journal, k)?
            };
            if moved {
                break;
            }
        }
        if !moved {
            stuck.push(journal.entries[k].to.clone());
        }
    }
    // Files at a temporary name the journal does not know it put there (a move that
    // happened but could not be reconciled): never finish over them either.
    for e in journal
        .entries
        .iter()
        .filter(|e| e.temp && is_temp_name(&e.to))
    {
        if !stuck.contains(&e.to) && exists(&fsops::abs_path(&ctx.root, &e.to)) {
            stuck.push(e.to.clone());
        }
    }
    Ok(stuck)
}

fn finish(
    ctx: &mut Ctx<'_>,
    journal: &mut Journal,
    forward: bool,
    report: &mut FilingReport,
) -> Result<()> {
    let now = journal::unix_now();
    let mut vacated: BTreeSet<String> = BTreeSet::new();
    for e in &journal.entries {
        let done_here = if forward {
            e.state == EntryState::Done
        } else {
            e.state == EntryState::Undone
        };
        if done_here {
            vacated.insert(parent_of(if forward { &e.from } else { &e.to }).to_owned());
        }
    }
    {
        let tx = ctx.catalog.conn_mut().transaction()?;
        for item in &mut journal.items {
            let states = journal
                .entries
                .iter()
                .filter(|e| e.item_uid == item.uid)
                .map(|e| e.state);
            if forward {
                let all_done = states.into_iter().all(|s| matches!(s, EntryState::Done));
                if item.complete && all_done && !item.filed {
                    let n = tx.execute(
                        "UPDATE items SET status = 'filed' WHERE uid = ?1
                           AND status IN ('accepted', 'filed')",
                        [&item.uid],
                    )?;
                    item.filed = n > 0;
                    report.items_filed += n;
                }
            } else {
                let none_left = states.into_iter().all(|s| s != EntryState::Done);
                if none_left {
                    let n = tx.execute(
                        "UPDATE items SET status = ?2 WHERE uid = ?1 AND status = 'filed'",
                        params![item.uid, item.prev_status],
                    )?;
                    item.filed = false;
                    report.items_restored += n;
                }
            }
        }
        tx.commit()?;
    }
    // Deepest first, so parents are checked after their children.
    let mut dirs: Vec<&String> = vacated.iter().filter(|d| !d.is_empty()).collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.matches('/').count()));
    for dir in dirs {
        let removed = fsops::remove_empty_dirs(&ctx.root, dir);
        report.folders_removed.extend(removed.iter().cloned());
        journal.removed_folders.extend(removed);
    }
    if forward {
        journal.state = JournalState::Complete;
        journal.finished = Some(now);
    } else {
        let left = journal.entries.iter().any(|e| e.state == EntryState::Done);
        journal.state = if left {
            JournalState::Complete
        } else {
            JournalState::Undone
        };
        journal.undone_at = Some(now);
    }
    journal::save(&ctx.meta, journal)
}

/// Journals not finished (interrupted apply or undo).
pub fn pending_journals(library: &Library) -> Result<Vec<Journal>> {
    Ok(journal::load_all(&library.meta_dir())?
        .into_iter()
        .filter(Journal::is_pending)
        .collect())
}

/// Apply `plan` (see the module docs). In `catalog-only` mode no file is touched: the
/// items are only marked filed. Fails if another journal is still pending.
pub fn apply(
    library: &mut Library,
    plan: &Plan,
    progress: &dyn FilingSink,
    cancel: &AtomicBool,
) -> Result<FilingReport> {
    if let Some(pending) = pending_journals(library)?.first() {
        return Err(Error::OrganizePending {
            id: pending.id.clone(),
        });
    }
    let mode = library.config().filing.mode;
    let steps = match mode {
        FilingMode::Move => order_steps(&plan.id, &plan.moves),
        FilingMode::CatalogOnly => Vec::new(),
    };
    let mut journal = Journal {
        format: JOURNAL_FORMAT,
        id: plan.id.clone(),
        seq: journal::next_seq(&library.meta_dir())?,
        created: journal::unix_now(),
        finished: None,
        state: JournalState::Applying,
        mode,
        entries: steps
            .into_iter()
            .map(|s| Entry {
                item_uid: s.mv.item_uid,
                hash: s.mv.hash,
                from: s.mv.from,
                from_disk: s.mv.from_disk,
                to: s.mv.to,
                temp: s.temp,
                state: EntryState::Pending,
                error: None,
            })
            .collect(),
        items: plan
            .items
            .iter()
            .filter(|i| !i.blocked)
            .map(|i| JournalItem {
                uid: i.uid.clone(),
                prev_status: i.status.clone(),
                complete: i.complete,
                filed: false,
            })
            .collect(),
        removed_folders: Vec::new(),
        undone_at: None,
    };
    if journal::load(&library.meta_dir(), &journal.id).is_ok() {
        return Err(Error::Conflict(format!(
            "plan {} was already applied; make a new plan",
            plan.id
        )));
    }
    journal::save(&library.meta_dir(), &journal)?;
    run(library, &mut journal, true, false, progress, cancel)
}

/// Undo an applied plan: move its files back (with the same checks) and restore the
/// items' statuses. Moves that cannot be reversed are reported; the journal then stays
/// `complete` so the undo can be retried.
pub fn undo(
    library: &mut Library,
    id: &str,
    progress: &dyn FilingSink,
    cancel: &AtomicBool,
) -> Result<FilingReport> {
    // Undoing one plan while another is half done could move files the other one
    // still has to put back.
    if let Some(pending) = pending_journals(library)?.into_iter().find(|j| j.id != id) {
        return Err(Error::OrganizePending { id: pending.id });
    }
    let mut journal = journal::load(&library.meta_dir(), id)?;
    if journal.state != JournalState::Complete {
        return Err(Error::Conflict(format!(
            "plan {id} cannot be undone (it is {:?})",
            journal.state
        )));
    }
    journal.state = JournalState::Undoing;
    journal::save(&library.meta_dir(), &journal)?;
    run(library, &mut journal, false, false, progress, cancel)
}

/// Finish an interrupted apply or undo.
pub fn resume(
    library: &mut Library,
    id: &str,
    progress: &dyn FilingSink,
    cancel: &AtomicBool,
) -> Result<FilingReport> {
    let mut journal = journal::load(&library.meta_dir(), id)?;
    match journal.state {
        JournalState::Applying => run(library, &mut journal, true, true, progress, cancel),
        JournalState::Undoing => run(library, &mut journal, false, true, progress, cancel),
        _ => Err(Error::Conflict(format!("plan {id} is not interrupted"))),
    }
}

/// Reverse an interrupted apply (moving back what was moved) or an interrupted undo
/// (re-applying what was moved back).
pub fn rollback(
    library: &mut Library,
    id: &str,
    progress: &dyn FilingSink,
    cancel: &AtomicBool,
) -> Result<FilingReport> {
    let mut journal = journal::load(&library.meta_dir(), id)?;
    let root = root_of(library);
    let meta = library.meta_dir();
    {
        let mut ctx = Ctx {
            root,
            meta: meta.clone(),
            catalog: library.catalog_mut(),
        };
        reconcile(&mut ctx, &mut journal)?;
    }
    match journal.state {
        JournalState::Applying => {
            journal.state = JournalState::Undoing;
            journal::save(&meta, &journal)?;
            run(library, &mut journal, false, true, progress, cancel)
        }
        JournalState::Undoing => {
            for entry in &mut journal.entries {
                if entry.state == EntryState::Undone {
                    entry.state = EntryState::Pending;
                }
            }
            journal.state = JournalState::Applying;
            journal::save(&meta, &journal)?;
            run(library, &mut journal, true, true, progress, cancel)
        }
        _ => Err(Error::Conflict(format!("plan {id} is not interrupted"))),
    }
}

#[cfg(test)]
mod tests;
