//! Applying, undoing, resuming and rolling back filing plans (design §8, steps 3–5).
//!
//! Every operation is driven by a journal ([`crate::journal`]) that is written and
//! synced before the first file is touched. Each move verifies the source (stat cache,
//! else a rehash against the expected hash), renames without ever replacing a file
//! (copy + verify + delete across volumes), and updates the catalog row in the same
//! step; the journal is flushed every [`FLUSH_EVERY`] moves, before a move into a path
//! an unflushed move vacated, around every cross-volume copy, and at the end. After a
//! crash, the journal stays `applying`/`undoing`: [`resume`] finishes the operation,
//! [`rollback`] reverses what was done. Both first reconcile entries whose move
//! happened on disk but was not yet recorded, by content (see [`reconcile`]).

pub mod fsops;

use crate::{
    catalog::{self, Catalog},
    folders::Roots,
    hash::ContentHash,
    journal::{self, Entry, EntryState, Journal, JournalItem, JournalState, JOURNAL_FORMAT},
    library::{FilingMode, Library},
    plan::{order_steps, parent_of, Plan},
    scan::{hasher, platform, walk::mtime_nanos, NoProgress},
    schema::path_key,
    Error, Result,
};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use unicode_normalization::UnicodeNormalization;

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
    /// Test hook: simulate a crash the `n`-th time (from 0) the named point is reached:
    /// `"after_catalog"` (a move recorded in the catalog, not yet in the journal),
    /// `"after_copy"` (a partial cross-volume copy written, not published),
    /// `"after_publish"` (a cross-volume copy published and recorded, source not yet
    /// deleted), `"in_finish"` (item statuses committed, journal not yet finished).
    pub(crate) static CRASH_AT: std::cell::Cell<Option<(&'static str, usize)>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn simulated_crash() -> Error {
    Error::Io(std::io::Error::other("simulated crash"))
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
            return Err(simulated_crash());
        }
    }
    Ok(())
}

#[cfg_attr(not(test), allow(unused_variables))]
fn crash_at(point: &'static str) -> Result<()> {
    #[cfg(test)]
    {
        let crash = CRASH_AT.with(|c| match c.get() {
            Some((p, 0)) if p == point => {
                c.set(None);
                true
            }
            Some((p, n)) if p == point => {
                c.set(Some((p, n - 1)));
                false
            }
            _ => false,
        });
        if crash {
            return Err(simulated_crash());
        }
    }
    Ok(())
}

/// Whether `path` is a temporary name made by [`crate::plan`] (`.archivist-<id>-<n>.tmp`)
/// or a partial cross-volume copy (`.archivist-part-<random>.tmp`).
pub(crate) fn is_temp_name(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.starts_with(".archivist-") && name.ends_with(".tmp")
}

/// Whether `path` names a partial cross-volume copy (see [`fsops::part_name`]).
fn is_part_name(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.starts_with(".archivist-part-") && name.ends_with(".tmp")
}

/// Context for one run.
struct Ctx<'a> {
    root: Roots,
    meta: PathBuf,
    /// The configured inbox folder: emptied, it stays.
    inbox: String,
    catalog: &'a mut Catalog,
}

impl<'a> Ctx<'a> {
    fn new(library: &'a mut Library) -> Ctx<'a> {
        let root = root_of(library);
        let meta = library.meta_dir();
        let inbox = library.config().filing.inbox.clone();
        Ctx {
            root,
            meta,
            inbox,
            catalog: library.catalog_mut(),
        }
    }
}

fn root_of(library: &Library) -> Roots {
    library.roots().clone()
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(fsops::long_path(path)).is_ok()
}

/// Folder listings (file names after NFC), read once per folder while reconciling.
#[derive(Default)]
struct Listings(std::collections::HashMap<PathBuf, HashSet<String>>);

impl Listings {
    /// Whether the folder of `path` lists exactly its file name (compared after NFC,
    /// case-sensitively). On a case-insensitive volume `exists("d/a.pdf")` is true for
    /// `d/A.pdf`; this tells the two apart.
    fn named_exactly(&mut self, path: &Path) -> bool {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return false;
        };
        let names = self.0.entry(parent.to_owned()).or_insert_with(|| {
            fs::read_dir(fsops::long_path(parent))
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|e| e.file_name().to_string_lossy().nfc().collect())
                        .collect()
                })
                .unwrap_or_default()
        });
        names.contains(&name.to_string_lossy().nfc().collect::<String>())
    }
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
    root: &Roots,
    from: &str,
    to: &str,
    to_disk: Option<&str>,
    hash: ContentHash,
) -> Result<()> {
    catalog_move_inner(catalog, root, from, to, to_disk, hash, false)
}

/// [`catalog_move`] for recovery, where the file may already have moved on to a later
/// step's destination (an intermediate temporary name): then only the row's path and
/// hash change; the later step records the stat.
fn catalog_move_recorded(
    catalog: &mut Catalog,
    root: &Roots,
    from: &str,
    to: &str,
    to_disk: Option<&str>,
    hash: ContentHash,
) -> Result<()> {
    catalog_move_inner(catalog, root, from, to, to_disk, hash, true)
}

fn catalog_move_inner(
    catalog: &mut Catalog,
    root: &Roots,
    from: &str,
    to: &str,
    to_disk: Option<&str>,
    hash: ContentHash,
    file_may_be_gone: bool,
) -> Result<()> {
    let abs = fsops::try_abs_path(root, to_disk.unwrap_or(to))?;
    let stat = match fs::metadata(fsops::long_path(&abs)) {
        Ok(metadata) => Some((
            metadata.len(),
            mtime_nanos(&metadata),
            platform::file_key(&fsops::long_path(&abs), &metadata),
        )),
        Err(e) if file_may_be_gone && e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let tx = catalog.conn_mut().transaction()?;
    if from != to {
        tx.execute("DELETE FROM locations WHERE path = ?1", [to])?;
    }
    let Some((size, mtime, key)) = stat else {
        let updated = tx.execute(
            "UPDATE locations SET path = ?2, disk_path = ?3, state = 'present', hash = ?4
             WHERE path = ?1",
            params![from, to, to_disk, hash],
        )?;
        if updated == 0 {
            tx.execute(
                "INSERT INTO locations(path, hash, size, mtime, state, disk_path)
                 VALUES (?1, ?2, 0, 0, 'present', ?3)",
                params![to, hash, to_disk],
            )?;
        }
        tx.commit()?;
        return Ok(());
    };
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

impl Ends<'_> {
    /// On-disk spelling of the target.
    fn dst_path(&self) -> &str {
        self.dst_disk.unwrap_or(self.dst)
    }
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

fn ends_of(e: &Entry, forward: bool) -> Ends<'_> {
    if forward {
        forward_ends(e)
    } else {
        reverse_ends(e)
    }
}

/// Remove the partial copy entry `i` recorded, if it is still there. Only a file with
/// a partial-copy name is ever removed: the name is unique to the run that made it.
fn clear_part(ctx: &Ctx<'_>, journal: &mut Journal, i: usize) {
    let Some(part) = journal.entries[i].part.take() else {
        return;
    };
    if !is_part_name(&part) {
        return;
    }
    if let Ok(abs) = fsops::try_abs_path(&ctx.root, &part) {
        if exists(&abs) {
            match fsops::remove_with_retry(&abs) {
                Ok(()) => {
                    tracing::info!(%part, "removed a partial copy left by an interrupted run")
                }
                Err(e) => {
                    tracing::warn!(%part, error = %e, "could not remove a partial copy");
                    journal.entries[i].part = Some(part);
                }
            }
        }
    }
}

/// Move entry `i` forward (`forward`) or back. `Ok(Err(message))` is a failed entry;
/// `Err` is fatal (catalog, journal).
fn transfer(
    ctx: &mut Ctx<'_>,
    journal: &mut Journal,
    i: usize,
    forward: bool,
    resuming: bool,
) -> Result<std::result::Result<(), String>> {
    let entry = journal.entries[i].clone();
    let ends = ends_of(&entry, forward);
    let hash = entry.hash;
    let (src, dst) = match (
        fsops::try_abs_path(&ctx.root, ends.src_disk),
        fsops::try_abs_path(&ctx.root, ends.dst_path()),
    ) {
        (Ok(src), Ok(dst)) => (src, dst),
        (Err(e), _) | (_, Err(e)) => return Ok(Err(e.to_string())),
    };
    if resuming {
        clear_part(ctx, journal, i);
    }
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
            journal.entries[i].copied_to = None;
            return Ok(Ok(()));
        }
        if !ctx.root.available(ends.src) {
            let name = crate::folders::split(ends.src).0.trim_end_matches(':');
            return Ok(Err(format!("the folder \"{name}\" is not connected")));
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
        let same = verify(ctx.catalog, &dst, ends.dst, hash);
        if same && entry.copied_to.as_deref() == Some(ends.dst) {
            // This run published a verified copy there before it was interrupted:
            // finish the cross-volume move.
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
            journal.entries[i].copied_to = None;
            return Ok(Ok(()));
        }
        // Never adopt a file this run did not create (review O4): both stay.
        return Ok(Err(if same {
            format!(
                "a file with the same content is already at {}; both were kept",
                ends.dst
            )
        } else {
            format!("a file already exists at {}", ends.dst)
        }));
    }
    match fsops::rename_into(&src, &dst) {
        Err(message) => return Ok(Err(message)),
        Ok(fsops::Renamed::Done) => crash_point()?,
        Ok(fsops::Renamed::CrossDevice) => {
            if let Err(message) = copy_across(ctx, journal, i, &ends, &src, &dst)? {
                return Ok(Err(message));
            }
        }
    }
    catalog_move(
        ctx.catalog,
        &ctx.root,
        ends.src,
        ends.dst,
        ends.dst_disk,
        hash,
    )?;
    journal.entries[i].copied_to = None;
    crash_at("after_catalog")?;
    Ok(Ok(()))
}

/// A move across volumes: copy to a uniquely named partial file (recorded in the
/// journal first), verify, publish it at `dst` (recorded as `copied_to`), then delete
/// the source. If the source cannot be deleted, the copy is taken back.
fn copy_across(
    ctx: &mut Ctx<'_>,
    journal: &mut Journal,
    i: usize,
    ends: &Ends<'_>,
    src: &Path,
    dst: &Path,
) -> Result<std::result::Result<(), String>> {
    let hash = journal.entries[i].hash;
    let folder = parent_of(ends.dst_path());
    let name = fsops::part_name();
    let part_rel = if folder.is_empty() {
        name
    } else {
        format!("{folder}/{name}")
    };
    let part = fsops::try_abs_path(&ctx.root, &part_rel)?;
    journal.entries[i].part = Some(part_rel);
    journal::save(&ctx.meta, journal)?;
    let copied = fsops::copy_to_part(src, &part, hash);
    crash_at("after_copy")?;
    let published = copied.and_then(|()| fsops::publish_part(&part, dst));
    journal.entries[i].part = None;
    if let Err(message) = published {
        journal::save(&ctx.meta, journal)?;
        return Ok(Err(message));
    }
    journal.entries[i].copied_to = Some(ends.dst.to_owned());
    journal::save(&ctx.meta, journal)?;
    crash_at("after_publish")?;
    if let Err(e) = fsops::remove_with_retry(src) {
        let message = match fsops::remove_with_retry(dst) {
            Ok(()) => {
                journal.entries[i].copied_to = None;
                format!(
                    "the original could not be deleted ({}); nothing was moved",
                    fsops::describe(&e)
                )
            }
            Err(_) => format!(
                "the original could not be deleted ({}); a verified copy was left at {}",
                fsops::describe(&e),
                ends.dst
            ),
        };
        journal::save(&ctx.meta, journal)?;
        return Ok(Err(message));
    }
    Ok(Ok(()))
}

/// Both paths name the same file (a case-only rename on a case-insensitive volume).
fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Whether the move `ends` of entry `e` happened, judged by content (review O3): its
/// destination holds the entry's content under exactly its name, and its source does
/// not (or this run recorded publishing a verified copy at the destination).
fn landed(ctx: &Ctx<'_>, names: &mut Listings, e: &Entry, ends: &Ends<'_>) -> bool {
    let (Ok(src), Ok(dst)) = (
        fsops::try_abs_path(&ctx.root, ends.src_disk),
        fsops::try_abs_path(&ctx.root, ends.dst_path()),
    ) else {
        return false;
    };
    if !(exists(&dst) && names.named_exactly(&dst) && verify(ctx.catalog, &dst, ends.src, e.hash)) {
        return false;
    }
    if e.copied_to.as_deref() == Some(ends.dst) {
        return true;
    }
    let src_holds = exists(&src)
        && names.named_exactly(&src)
        && !same_file(&src, &dst)
        && verify(ctx.catalog, &src, ends.src, e.hash);
    !src_holds
}

/// Record moves that happened on disk but not in the journal (interrupted runs), and
/// remove partial copies they left.
///
/// The interrupted run made the pending moves in order (an apply: pending entries
/// forward; an undo: done entries reversed, newest first). A source path may be
/// reused by a later move (a swap, a chain `v02→v03`, `v01→v02`), so "the source is
/// gone" proves nothing. Instead, walking the sequence backwards, a move happened if
/// the next move of the same file (the next one leaving its destination) happened, or
/// else if its destination holds its content and its source does not ([`landed`]).
/// The recorded moves are then applied to the catalog in their original order.
fn reconcile(ctx: &mut Ctx<'_>, journal: &mut Journal) -> Result<()> {
    for i in 0..journal.entries.len() {
        clear_part(ctx, journal, i);
    }
    let seq: Vec<(usize, bool)> = match journal.state {
        JournalState::Applying => (0..journal.entries.len())
            .filter(|&i| journal.entries[i].state == EntryState::Pending)
            .map(|i| (i, true))
            .collect(),
        JournalState::Undoing => (0..journal.entries.len())
            .rev()
            .filter(|&i| journal.entries[i].state == EntryState::Done)
            .map(|i| (i, false))
            .collect(),
        _ => return Ok(()),
    };
    // Sequence positions of the moves leaving each path, in order.
    let mut leaving: std::collections::HashMap<String, Vec<usize>> =
        std::collections::HashMap::new();
    for (t, &(j, fw)) in seq.iter().enumerate() {
        let key = path_key(ends_of(&journal.entries[j], fw).src);
        leaving.entry(key).or_default().push(t);
    }
    let mut names = Listings::default();
    let mut happened = vec![false; seq.len()];
    for k in (0..seq.len()).rev() {
        let (i, forward) = seq[k];
        let e = &journal.entries[i];
        let ends = ends_of(e, forward);
        let next = leaving.get(&path_key(ends.dst)).and_then(|ts| {
            let after = ts.partition_point(|&t| t <= k);
            ts.get(after).copied()
        });
        if let Some(t) = next {
            if happened[t] && journal.entries[seq[t].0].hash == e.hash {
                happened[k] = true;
                continue;
            }
        }
        happened[k] = landed(ctx, &mut names, e, &ends);
    }
    for (k, &(i, forward)) in seq.iter().enumerate() {
        if !happened[k] {
            continue;
        }
        let e = journal.entries[i].clone();
        let ends = ends_of(&e, forward);
        if e.copied_to.as_deref() == Some(ends.dst) {
            // A published, verified copy whose source was not deleted yet.
            if let Ok(src) = fsops::try_abs_path(&ctx.root, ends.src_disk) {
                let dst = fsops::try_abs_path(&ctx.root, ends.dst_path())?;
                if exists(&src)
                    && names.named_exactly(&src)
                    && !same_file(&src, &dst)
                    && verify(ctx.catalog, &src, ends.src, e.hash)
                    && fsops::remove_with_retry(&src).is_err()
                {
                    continue;
                }
            }
        }
        catalog_move_recorded(
            ctx.catalog,
            &ctx.root,
            ends.src,
            ends.dst,
            ends.dst_disk,
            e.hash,
        )?;
        let entry = &mut journal.entries[i];
        entry.state = if forward {
            EntryState::Done
        } else {
            EntryState::Undone
        };
        entry.error = None;
        entry.copied_to = None;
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
    let mut ctx = Ctx::new(library);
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
    // Paths vacated by moves the journal file does not record yet.
    let mut vacated: HashSet<String> = HashSet::new();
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
        let ends = ends_of(&entry, forward);
        progress.progress(FilingProgress {
            done: n as u64,
            total,
            current_path: Some(ends.dst.to_owned()),
        });
        // A move into a path an unrecorded move vacated: record that move first, so
        // recovery never has to tell the two files apart by content alone (review O3).
        if vacated.contains(&path_key(ends.dst)) {
            journal::save(&ctx.meta, journal)?;
            vacated.clear();
            since_flush = 0;
        }
        match transfer(&mut ctx, journal, i, forward, resuming)? {
            Ok(()) => {
                vacated.insert(path_key(ends.src));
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
            vacated.clear();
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
    if transfer(ctx, journal, j, false, false)?.is_ok() {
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
    if transfer(ctx, journal, u, true, false)?.is_ok() {
        journal.entries[u].state = EntryState::Done;
        journal.entries[u].error = None;
        return Ok(true);
    }
    Ok(false)
}

/// Move a parked file back to where it came from (its park entry, reversed).
fn reverse_park(ctx: &mut Ctx<'_>, journal: &mut Journal, k: usize) -> Result<bool> {
    if transfer(ctx, journal, k, false, false)?.is_ok() {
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
    // Items a newer, applied plan filed: undoing this older plan leaves their status
    // alone (review O9).
    let filed_later: HashSet<String> = if forward {
        HashSet::new()
    } else {
        journal::load_all(&ctx.meta)?
            .iter()
            .filter(|j| j.seq > journal.seq && j.state == JournalState::Complete)
            .flat_map(|j| j.items.iter().filter(|i| i.filed).map(|i| i.uid.clone()))
            .collect()
    };
    {
        let tx = ctx.catalog.conn_mut().transaction()?;
        for item in &mut journal.items {
            let mut states = journal
                .entries
                .iter()
                .filter(|e| e.item_uid == item.uid)
                .map(|e| e.state);
            let moved_back = journal
                .entries
                .iter()
                .any(|e| e.item_uid == item.uid && e.state == EntryState::Undone);
            if forward {
                let all_done = states.all(|s| matches!(s, EntryState::Done));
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
                let none_left = states.all(|s| s != EntryState::Done);
                // Only an item this plan filed, or whose files it moved back, gets its
                // previous status back.
                if none_left && (moved_back || (item.filed && !filed_later.contains(&item.uid))) {
                    let n = tx.execute(
                        "UPDATE items SET status = ?2 WHERE uid = ?1 AND status = 'filed'",
                        params![item.uid, item.prev_status],
                    )?;
                    report.items_restored += n;
                }
                if none_left {
                    item.filed = false;
                }
            }
        }
        tx.commit()?;
    }
    crash_at("in_finish")?;
    // Deepest first, so parents are checked after their children.
    let mut dirs: Vec<&String> = vacated.iter().filter(|d| !d.is_empty()).collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.matches('/').count()));
    for dir in dirs {
        let removed = fsops::remove_empty_dirs(&ctx.root, dir, &[ctx.inbox.as_str()]);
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

/// Fail if an interrupted run (other than `except`) or an unusable journal file is in
/// the way.
fn ensure_unblocked(library: &Library, except: Option<&str>) -> Result<()> {
    match journal::blocker(&journal::list(&library.meta_dir())?, except) {
        Some(blocker) => Err(blocker.into_error()),
        None => Ok(()),
    }
}

/// Apply `plan` (see the module docs). In `catalog-only` mode no file is touched: the
/// items are only marked filed. Fails if another journal is still pending.
pub fn apply(
    library: &mut Library,
    plan: &Plan,
    progress: &dyn FilingSink,
    cancel: &AtomicBool,
) -> Result<FilingReport> {
    ensure_unblocked(library, None)?;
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
                part: None,
                copied_to: None,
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
        library_id: Some(library.config().id.clone()),
        machine_id: Some(crate::stamp::machine_id().to_owned()),
        host: Some(crate::stamp::host_name().to_owned()),
    };
    if let Some(bad) = journal
        .entries
        .iter()
        .flat_map(|e| [Some(&e.from), e.from_disk.as_ref(), Some(&e.to)])
        .flatten()
        .find(|p| !fsops::is_safe_rel(p))
    {
        return Err(Error::Conflict(format!(
            "the plan names the path {bad:?}, which is not inside the library"
        )));
    }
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
    ensure_unblocked(library, Some(id))?;
    let mut journal = journal::load(&library.meta_dir(), id)?;
    check_library(library, &journal)?;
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

/// A journal of another library is never run.
fn check_library(library: &Library, journal: &Journal) -> Result<()> {
    match &journal.library_id {
        Some(id) if *id != library.config().id => Err(Error::InvalidJournal(format!(
            "{}.json belongs to another library",
            journal.id
        ))),
        _ => Ok(()),
    }
}

/// Resume and rollback move files without asking: only for journals of this library
/// written (or adopted) on this computer (review O2).
fn check_origin(library: &Library, journal: &Journal) -> Result<()> {
    check_library(library, journal)?;
    if journal.machine_id.as_deref() != Some(crate::stamp::machine_id()) {
        return Err(Error::JournalForeign {
            id: journal.id.clone(),
            host: journal.host.clone(),
        });
    }
    Ok(())
}

/// Take over an interrupted journal written on another computer (or by an older
/// version) after the user confirmed it, so [`resume`] and [`rollback`] accept it.
pub fn adopt(library: &Library, id: &str) -> Result<()> {
    let mut journal = journal::load(&library.meta_dir(), id)?;
    check_library(library, &journal)?;
    journal.library_id = Some(library.config().id.clone());
    journal.machine_id = Some(crate::stamp::machine_id().to_owned());
    journal.host = Some(crate::stamp::host_name().to_owned());
    journal::save(&library.meta_dir(), &journal)
}

/// Finish an interrupted apply or undo.
pub fn resume(
    library: &mut Library,
    id: &str,
    progress: &dyn FilingSink,
    cancel: &AtomicBool,
) -> Result<FilingReport> {
    let mut journal = journal::load(&library.meta_dir(), id)?;
    if !journal.is_pending() {
        return Err(Error::Conflict(format!("plan {id} is not interrupted")));
    }
    check_origin(library, &journal)?;
    match journal.state {
        JournalState::Applying => run(library, &mut journal, true, true, progress, cancel),
        _ => run(library, &mut journal, false, true, progress, cancel),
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
    if !journal.is_pending() {
        return Err(Error::Conflict(format!("plan {id} is not interrupted")));
    }
    check_origin(library, &journal)?;
    let meta = library.meta_dir();
    {
        let mut ctx = Ctx::new(library);
        reconcile(&mut ctx, &mut journal)?;
    }
    match journal.state {
        JournalState::Applying => {
            journal.state = JournalState::Undoing;
            journal::save(&meta, &journal)?;
            run(library, &mut journal, false, true, progress, cancel)
        }
        _ => {
            for entry in &mut journal.entries {
                if entry.state == EntryState::Undone {
                    entry.state = EntryState::Pending;
                }
            }
            journal.state = JournalState::Applying;
            journal::save(&meta, &journal)?;
            run(library, &mut journal, true, true, progress, cancel)
        }
    }
}

#[cfg(test)]
mod tests;
