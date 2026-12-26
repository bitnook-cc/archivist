//! Managing search indexes on this computer (`docs/indexing.md` §2.1, §4.4, §4.6): the
//! estimate shown before indexing is turned on, the one-time prompt, the list of every
//! index on this computer with its size, deleting one or all, the 90-day rule for
//! libraries not opened any more, and "Delete unused text now".
//!
//! The app and the CLI both use this module, so the CLI can do everything the app can
//! (`archivist index --estimate`, `--list`, `--off --delete`, `--delete-all`,
//! `--purge-unused`, `--forget-old`).
//!
//! Folders are found under [`crate::home::index_dir`] ([`Indexes::user`]); tests use a
//! folder of their own ([`Indexes::at`]).

use super::{
    store::{self, normalize_root, IndexFolder, TextIndex, LOCK_FILE, OWNER_FILE},
    Switch,
};
use crate::{ContentHash, Error, ReadOnlyLibrary, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};

/// Media types whose text is indexed (phase 1b: PDFs by page, EPUBs by section).
pub const TEXT_TYPES: [&str; 2] = ["application/pdf", "application/epub+zip"];

/// Bytes on disk per indexed page, before this computer has measured its own (§4.4):
/// the phase 1a measurement with SQLite FTS5 gave 4.26 KB per page (compressed text
/// plus both FTS tables, `tools/index-bench/RESULTS.md`), plus about 40 bytes of row
/// overhead in the real schema; rounded up.
pub const BYTES_PER_PAGE: u64 = 4_400;
/// Pages read per minute, before this computer has measured its own. The smoke test
/// read 1,839 pages of 10 PDFs in 7.6 s (about 14,500 pages a minute) on a fast
/// desktop in the foreground; the app indexes at low priority with one helper, and
/// many computers are slower, so the estimate assumes well under half of that.
pub const PAGES_PER_MINUTE: u64 = 6_000;
/// Bytes per page assumed for a PDF whose page count is not known (no PDF info): the
/// game books of the test library with known counts average about 350 KB a page.
pub const PDF_BYTES_PER_PAGE: u64 = 300_000;
/// Bytes per page assumed for an EPUB (compressed text and a few images).
pub const EPUB_BYTES_PER_PAGE: u64 = 3_000;
/// A file whose page count is estimated from its size counts at most this many pages
/// (large files are large because of pictures, not text).
pub const MAX_ESTIMATED_PAGES: u64 = 1_500;
/// A library's own figures replace the defaults once it has this many pages indexed.
pub const MEASURE_MIN_PAGES: u64 = 200;

/// The one-time prompt (§2.1) comes for any library (other than comics) with at least
/// this many PDFs and EPUBs on this computer…
pub const PROMPT_MIN_FILES: u64 = 20;
/// …or at least this many estimated pages.
pub const PROMPT_MIN_PAGES: u64 = 2_000;
/// Indexes of libraries not opened for this long are deleted (§4.6); they are rebuilt
/// if the library is opened again.
pub const UNUSED_AFTER: Duration = Duration::from_secs(90 * 24 * 60 * 60);
/// When an index was last used, inside its folder.
pub const OPENED_FILE: &str = "opened.json";

/// Meta keys of the measured reading speed (cumulative over passes).
const SPEED_PAGES: &str = "measured_pages";
const SPEED_MILLIS: &str = "measured_millis";

// ---- The estimate (§2.1, §4.4) ---------------------------------------------------

/// What indexing a library would take: "About 14,800 pages in 312 files · up to 100 MB
/// and roughly 20 minutes."
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Estimate {
    /// PDFs and EPUBs with a copy on this computer.
    pub files: u64,
    /// Their pages: from PDF info where known, else from the file size.
    pub pages: u64,
    /// Of `files`, those whose page count came from PDF info.
    pub pages_known: u64,
    /// PDFs and EPUBs only online, never read: not counted above (indexed once they
    /// are on this computer).
    pub online_only: u64,
    /// Space the index would take.
    pub bytes: u64,
    /// Time to read everything, in minutes (at least 1 when there is anything).
    pub minutes: u64,
    pub bytes_per_page: u64,
    pub pages_per_minute: u64,
    /// The figures per page come from this computer's index of this library.
    pub measured: bool,
}

/// Estimated pages of one file.
fn file_pages(media_type: &str, size: u64, known: Option<u32>) -> u64 {
    if let Some(pages) = known {
        return u64::from(pages);
    }
    let per = if media_type == TEXT_TYPES[0] {
        PDF_BYTES_PER_PAGE
    } else {
        EPUB_BYTES_PER_PAGE
    };
    size.div_ceil(per).clamp(1, MAX_ESTIMATED_PAGES)
}

/// This computer's figures for an index: `(bytes per page, pages per minute)`, each
/// `None` until there is enough to go on.
fn measured(index: &TextIndex) -> Result<(Option<u64>, Option<u64>)> {
    let pages: u64 = index
        .conn()
        .query_row("SELECT count(*) FROM units", [], |r| r.get(0))?;
    let per_page = (pages >= MEASURE_MIN_PAGES).then(|| index.bytes() / pages.max(1));
    let read = |key| -> Result<u64> {
        Ok(index
            .meta(key)?
            .and_then(|v| v.parse().ok())
            .unwrap_or_default())
    };
    let (speed_pages, millis) = (read(SPEED_PAGES)?, read(SPEED_MILLIS)?);
    let speed = (speed_pages >= MEASURE_MIN_PAGES && millis > 0)
        .then(|| (speed_pages * 60_000 / millis).max(1));
    Ok((per_page.filter(|b| *b > 0), speed))
}

/// The estimate for `library` on this computer (reads only).
pub fn estimate(library: &ReadOnlyLibrary) -> Result<Estimate> {
    let known = library.page_counts()?;
    let mut out = Estimate {
        bytes_per_page: BYTES_PER_PAGE,
        pages_per_minute: PAGES_PER_MINUTE,
        ..Estimate::default()
    };
    for state in library.content_states(None)? {
        if !TEXT_TYPES.contains(&state.media_type.as_str()) {
            continue;
        }
        if state.present == 0 {
            if state.pending > 0 {
                out.online_only += 1;
            }
            continue;
        }
        let pages = known.get(&state.hash).copied();
        out.files += 1;
        out.pages_known += u64::from(pages.is_some());
        out.pages += file_pages(&state.media_type, state.size, pages);
    }
    if let Some(index) = TextIndex::open_reader(library)? {
        let (per_page, speed) = measured(&index)?;
        if let Some(b) = per_page {
            out.bytes_per_page = b;
            out.measured = true;
        }
        if let Some(s) = speed {
            out.pages_per_minute = s;
            out.measured = true;
        }
    }
    out.bytes = out.pages * out.bytes_per_page;
    out.minutes = if out.pages == 0 {
        0
    } else {
        out.pages.div_ceil(out.pages_per_minute).max(1)
    };
    Ok(out)
}

/// Add a pass's reading time to the index's measured speed (the app and the CLI call
/// it after [`super::Worker::run`] with the pages written and the time spent).
pub fn record_speed(index: &TextIndex, pages: u64, elapsed: Duration) -> Result<()> {
    if pages == 0 {
        return Ok(());
    }
    let read = |key| -> Result<u64> {
        Ok(index
            .meta(key)?
            .and_then(|v| v.parse().ok())
            .unwrap_or_default())
    };
    let millis = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    index.set_meta(SPEED_PAGES, &(read(SPEED_PAGES)? + pages).to_string())?;
    index.set_meta(
        SPEED_MILLIS,
        &(read(SPEED_MILLIS)?.saturating_add(millis)).to_string(),
    )?;
    Ok(())
}

// ---- The one-time prompt (§2.1) --------------------------------------------------

/// Whether a library of kind `kind` with this estimate gets the one-time "Also make
/// the text of your books searchable?" prompt: TTRPG and Books libraries with any
/// PDF or EPUB on this computer; other libraries with at least [`PROMPT_MIN_FILES`]
/// such files or [`PROMPT_MIN_PAGES`] estimated pages; never comics (little to read;
/// the switch is still there).
pub fn prompt_eligible(kind: &str, estimate: &Estimate) -> bool {
    match kind {
        // Little or nothing to read in comics and videos.
        "comics" | "movies" | "tv" => false,
        "ttrpg" | "books" => estimate.files > 0,
        _ => estimate.files >= PROMPT_MIN_FILES || estimate.pages >= PROMPT_MIN_PAGES,
    }
}

/// Whether to show the prompt now: eligible, indexing off and the prompt never
/// dismissed on this computer.
pub fn should_prompt(library: &ReadOnlyLibrary, estimate: &Estimate) -> bool {
    let switch = super::switch(library.id(), library.root());
    !switch.enabled && !switch.prompt_dismissed && prompt_eligible(&library.config().kind, estimate)
}

/// Remember that the prompt was answered (Turn on or Not now) for this library on this
/// computer.
pub fn dismiss_prompt(library_id: &str, root: &Path) -> Result<()> {
    let switch = super::switch(library_id, root);
    super::set_switch(
        library_id,
        root,
        Switch {
            prompt_dismissed: true,
            ..switch
        },
    )
}

// ---- One library's index: coverage and status ------------------------------------

/// How far a library's index is: pages stored for content still in the library, and
/// that plus the estimated pages of what waits (`"1,240 of 14,800 pages"`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Coverage {
    pub pages_done: u64,
    pub pages_total: u64,
    /// Files waiting in the queue (including those waiting for a new scan).
    pub files_waiting: u64,
}

/// [`Coverage`] of `library` from its index's queue (as the last pass left it) and
/// stored pages, or from the estimate when there is no index yet.
pub fn coverage(library: &ReadOnlyLibrary) -> Result<Coverage> {
    let Some(index) = TextIndex::open_reader(library)? else {
        let e = estimate(library)?;
        return Ok(Coverage {
            pages_done: 0,
            pages_total: e.pages,
            files_waiting: e.files,
        });
    };
    let states = library.content_states(None)?;
    let present: HashSet<ContentHash> = states
        .iter()
        .filter(|s| s.present > 0)
        .map(|s| s.hash)
        .collect();
    let conn = index.conn();
    let mut done = 0u64;
    {
        let mut stmt = conn.prepare("SELECT hash, units FROM docs")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, ContentHash>(0)?, r.get::<_, u64>(1)?))
        })?;
        for row in rows {
            let (hash, units) = row?;
            if present.contains(&hash) {
                done += units;
            }
        }
    }
    let queued: Vec<ContentHash> = conn
        .prepare("SELECT hash FROM queue")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let known = library.page_counts()?;
    let by_hash: std::collections::HashMap<ContentHash, (&str, u64)> = states
        .iter()
        .map(|s| (s.hash, (s.media_type.as_str(), s.size)))
        .collect();
    let waiting: u64 = queued
        .iter()
        .filter_map(|h| {
            let (media, size) = by_hash.get(h)?;
            Some(file_pages(media, *size, known.get(h).copied()))
        })
        .sum();
    Ok(Coverage {
        pages_done: done,
        pages_total: done + waiting,
        files_waiting: queued.len() as u64,
    })
}

/// Everything Settings › Search inside files shows about one library.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Overview {
    pub status: super::IndexStatus,
    pub estimate: Estimate,
    pub coverage: Coverage,
    /// Show the one-time prompt now ([`should_prompt`]).
    pub prompt: bool,
    pub prompt_dismissed: bool,
    /// Indexed books that look scanned (little or poor text on most pages): searchable
    /// once OCR exists (phase 2).
    pub looks_scanned: u64,
}

/// Books that look scanned: fewer than `max(100, 50 × pages)` characters in all, or
/// at least three quarters of their pages flagged `needs_ocr` (§3, the document-level
/// summary of ttrpg-indexer's rule).
fn looks_scanned(index: &TextIndex) -> Result<u64> {
    Ok(index.conn().query_row(
        "SELECT count(*) FROM docs
         WHERE chars < max(100, 50 * units) OR needs_ocr * 4 >= units * 3",
        [],
        |r| r.get(0),
    )?)
}

/// [`Overview`] of `library` (reads only; no lock).
pub fn overview(library: &ReadOnlyLibrary) -> Result<Overview> {
    let status = super::status(library)?;
    let estimate = estimate(library)?;
    let coverage = coverage(library)?;
    let switch = super::switch(library.id(), library.root());
    let scanned = match TextIndex::open_reader(library)? {
        Some(index) => looks_scanned(&index)?,
        None => 0,
    };
    Ok(Overview {
        prompt: should_prompt(library, &estimate),
        prompt_dismissed: switch.prompt_dismissed,
        status,
        estimate,
        coverage,
        looks_scanned: scanned,
    })
}

/// "Delete unused text now" (§4.6, decision 6): purge at once every hash that has no
/// location on this computer or online any more (missing, excluded, superseded, no
/// item), without waiting for the retention period. Needs the index lock
/// ([`Error::IndexBusy`] while indexing runs elsewhere). Returns how many were purged.
pub fn purge_unused(library: &ReadOnlyLibrary) -> Result<u64> {
    if TextIndex::open_reader(library)?.is_none() {
        return Ok(0);
    }
    let mut index = TextIndex::open_writer(library)?;
    purge_unused_in(library, &mut index)
}

pub(crate) fn purge_unused_in(library: &ReadOnlyLibrary, index: &mut TextIndex) -> Result<u64> {
    let live: HashSet<ContentHash> = library
        .content_states(None)?
        .into_iter()
        .filter(|s| s.live())
        .map(|s| s.hash)
        .collect();
    let stored: Vec<ContentHash> = index
        .conn()
        .prepare(
            "SELECT hash FROM docs UNION SELECT hash FROM outcomes UNION SELECT hash FROM orphans",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut purged = 0;
    for hash in stored.iter().filter(|h| !live.contains(*h)) {
        index.purge(hash)?;
        purged += 1;
    }
    if purged > 0 {
        index.engine().maintain(index.conn())?;
        // Give the space back to the disk.
        let _ = index
            .conn()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM;");
    }
    Ok(purged)
}

// ---- Every index on this computer (§4.6) -----------------------------------------

/// One index folder on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IndexEntry {
    /// The folder's name under `indexes` (what [`Indexes::delete`] takes).
    pub folder: String,
    pub path: PathBuf,
    pub library_id: Option<String>,
    /// The library root it was built for (`owner.json`).
    pub root: Option<String>,
    /// The library's name, when its folder (or the recent list) still knows it.
    pub name: Option<String>,
    /// The library's folder holds this library right now.
    pub root_exists: bool,
    /// Indexing is on for it on this computer.
    pub enabled: bool,
    pub bytes: u64,
    /// When the library was last opened with this index (unix seconds), if known.
    pub last_opened: Option<i64>,
}

/// What deleting several indexes did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DeleteReport {
    pub deleted: u64,
    pub bytes: u64,
    /// Folders left because they are in use (indexing or a search right now).
    pub busy: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Opened {
    at: i64,
}

/// Size of everything under `dir`.
fn dir_bytes(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_bytes(&e.path()),
            _ => e.metadata().map(|m| m.len()).unwrap_or(0),
        })
        .sum()
}

fn read_opened(folder: &Path) -> Option<i64> {
    let bytes = std::fs::read(folder.join(OPENED_FILE)).ok()?;
    serde_json::from_slice::<Opened>(&bytes).ok().map(|o| o.at)
}

/// When the folder was last used: its `opened.json`, else the newest file in it.
fn last_used(folder: &Path) -> Option<i64> {
    read_opened(folder).or_else(|| {
        std::fs::read_dir(folder)
            .ok()?
            .flatten()
            .filter_map(|e| e.metadata().ok()?.modified().ok())
            .max()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
    })
}

/// Record that the library `library_id` at `root` was opened now, if this computer has
/// an index for it (no folder is created). Keeps the index from the 90-day rule.
pub fn touch(library_id: &str, root: &Path) -> Result<()> {
    let folder = super::index_folder(library_id, root, false)?;
    touch_folder(&folder.path, store::now())
}

pub(crate) fn touch_folder(folder: &Path, at: i64) -> Result<()> {
    if !folder.join(OWNER_FILE).is_file() {
        return Ok(());
    }
    let tmp = folder.join(format!("{OPENED_FILE}.tmp"));
    std::fs::write(
        &tmp,
        serde_json::to_vec(&Opened { at }).expect("serializes"),
    )?;
    std::fs::rename(&tmp, folder.join(OPENED_FILE))?;
    Ok(())
}

/// Remove an index folder, unless a writer holds its lock ([`Error::IndexBusy`]) or a
/// reader has its database open (Windows refuses; reported as busy too).
fn remove_folder(path: &Path) -> Result<u64> {
    if !path.is_dir() {
        return Ok(0);
    }
    let lock = path.join(LOCK_FILE);
    if lock.exists() {
        // Taken and released at once: whoever indexes holds it for the whole pass.
        let held = crate::lock::try_lock_file(&lock)?;
        if held.is_none() {
            return Err(Error::IndexBusy(lock));
        }
    }
    let bytes = dir_bytes(path);
    let busy = |e: std::io::Error| -> Error {
        if e.kind() == std::io::ErrorKind::PermissionDenied || is_sharing(&e) {
            Error::IndexBusy(path.to_owned())
        } else {
            e.into()
        }
    };
    // The database first: when a reader still has it open (Windows refuses), nothing
    // else is gone yet, so the folder stays a whole index with its owner record.
    for suffix in ["", "-wal", "-shm"] {
        match std::fs::remove_file(path.join(format!("{}{suffix}", store::DB_FILE))) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(busy(e)),
        }
    }
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(bytes),
        Err(e) => Err(busy(e)),
    }
}

fn is_sharing(e: &std::io::Error) -> bool {
    // ERROR_SHARING_VIOLATION / ERROR_LOCK_VIOLATION on Windows.
    cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33))
}

/// The search indexes of one user on this computer.
#[derive(Debug, Clone)]
pub struct Indexes {
    base: PathBuf,
}

impl Indexes {
    /// This user's (`crate::home::index_dir`).
    pub fn user() -> Result<Indexes> {
        let base = crate::home::index_dir()
            .ok_or_else(|| Error::Io(std::io::Error::other("no folder for search indexes")))?;
        Ok(Indexes { base })
    }

    /// The indexes kept in `base` (tests).
    pub fn at(base: impl Into<PathBuf>) -> Indexes {
        Indexes { base: base.into() }
    }

    /// The `indexes` folder.
    pub fn base(&self) -> &Path {
        &self.base
    }

    /// Every index folder, largest first.
    pub fn list(&self) -> Vec<IndexEntry> {
        let Ok(entries) = std::fs::read_dir(&self.base) else {
            return Vec::new();
        };
        let recent = crate::recent::list();
        let mut out: Vec<IndexEntry> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| {
                let path = e.path();
                let owner = store::read_owner_of(&path);
                let (library_id, root) = match owner {
                    Some((id, root)) => (Some(id), Some(root)),
                    None => (None, None),
                };
                let config = root
                    .as_deref()
                    .and_then(|r| crate::library::read_config(Path::new(r)).ok())
                    .filter(|c| Some(&c.id) == library_id.as_ref());
                let name = config.as_ref().map(|c| c.name.clone()).or_else(|| {
                    let root = root.as_deref()?;
                    recent
                        .iter()
                        .find(|r| normalize_root(&r.root) == root)
                        .map(|r| r.name.clone())
                });
                let enabled = match (&library_id, &root) {
                    (Some(id), Some(root)) => super::switch(id, Path::new(root)).enabled,
                    _ => false,
                };
                IndexEntry {
                    folder: e.file_name().to_string_lossy().into_owned(),
                    bytes: dir_bytes(&path),
                    last_opened: last_used(&path),
                    root_exists: config.is_some(),
                    path,
                    library_id,
                    root,
                    name,
                    enabled,
                }
            })
            .collect();
        out.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.folder.cmp(&b.folder)));
        out
    }

    /// Space used by all of them.
    pub fn total_bytes(&self) -> u64 {
        dir_bytes(&self.base)
    }

    fn folder_path(&self, folder: &str) -> Result<PathBuf> {
        let ok = !folder.is_empty()
            && folder != "."
            && folder != ".."
            && !folder.contains(['/', '\\', ':']);
        if !ok {
            return Err(Error::Conflict(format!("{folder} is not a search index")));
        }
        Ok(self.base.join(folder))
    }

    /// Delete one index folder by name ([`IndexEntry::folder`]) and turn indexing off for
    /// its library on this computer (otherwise it would be rebuilt at once). Returns the
    /// bytes freed. [`Error::IndexBusy`] while it is being written or read.
    pub fn delete(&self, folder: &str) -> Result<u64> {
        let path = self.folder_path(folder)?;
        let owner = store::read_owner_of(&path);
        let bytes = remove_folder(&path)?;
        if let Some((id, root)) = owner {
            switch_off(&id, Path::new(&root))?;
        }
        Ok(bytes)
    }

    /// Delete every index folder (those in use are left and named in the report), and
    /// turn indexing off for their libraries.
    pub fn delete_all(&self) -> DeleteReport {
        let mut report = DeleteReport::default();
        for entry in self.list() {
            match self.delete(&entry.folder) {
                Ok(bytes) => {
                    report.deleted += 1;
                    report.bytes += bytes;
                }
                Err(_) => report.busy.push(entry.folder),
            }
        }
        report
    }

    /// The 90-day rule (§4.6): delete the indexes whose library was not opened for
    /// `max_age` (normally [`UNUSED_AFTER`]), except `keep` (the open library's). The
    /// switch stays as it was, so an index comes back when its library is opened again.
    /// Returns the deleted entries; folders in use are skipped quietly.
    pub fn delete_unused(&self, max_age: Duration, keep: Option<&Path>) -> Vec<IndexEntry> {
        let cutoff = store::now() - max_age.as_secs() as i64;
        self.list()
            .into_iter()
            .filter(|e| keep != Some(e.path.as_path()))
            .filter(|e| e.last_opened.is_none_or(|t| t < cutoff))
            .filter(|e| remove_folder(&e.path).is_ok())
            .collect()
    }
}

/// Turn indexing off for a library on this computer, keeping its prompt flag.
fn switch_off(library_id: &str, root: &Path) -> Result<()> {
    let switch = super::switch(library_id, root);
    if !switch.enabled {
        return Ok(());
    }
    super::set_switch(
        library_id,
        root,
        Switch {
            enabled: false,
            ..switch
        },
    )
}

/// The folder of `library`'s index on this computer.
pub fn folder_of(library_id: &str, root: &Path) -> Result<IndexFolder> {
    super::index_folder(library_id, root, false)
}

/// Turn indexing off for the library `library_id` at `root` on this computer; with
/// `delete`, also delete its index (§2.1, "Turn off": Keep or Delete). Returns the
/// bytes freed. [`Error::IndexBusy`] when deleting while it is being written.
pub fn turn_off(library_id: &str, root: &Path, delete: bool) -> Result<u64> {
    switch_off(library_id, root)?;
    if !delete {
        return Ok(0);
    }
    delete_for(library_id, root)
}

/// Delete the index of the library `library_id` at `root` on this computer, if any,
/// and turn indexing off for it (a library forgotten from Recent, or whose folder is
/// gone). Returns the bytes freed.
pub fn delete_for(library_id: &str, root: &Path) -> Result<u64> {
    let folder = folder_of(library_id, root)?;
    let bytes = remove_folder(&folder.path)?;
    switch_off(library_id, root)?;
    Ok(bytes)
}

/// The index entry of the library at `root` (any id), for a library that may be gone
/// (Welcome › forget from Recent): matched by the root recorded in `owner.json`.
pub fn entry_for_root(indexes: &Indexes, root: &Path) -> Option<IndexEntry> {
    let root = normalize_root(root);
    indexes
        .list()
        .into_iter()
        .find(|e| e.root.as_deref() == Some(root.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{index::set_switch, Library, NoProgress};
    use std::sync::atomic::AtomicBool;

    fn library_with(kind: &str, files: &[(&str, usize)]) -> (tempfile::TempDir, ReadOnlyLibrary) {
        crate::home::isolate_for_tests();
        let dir = tempfile::tempdir().unwrap();
        for (name, size) in files {
            let mut bytes = b"%PDF-1.4\n".to_vec();
            bytes.extend(name.bytes().cycle().take(*size));
            std::fs::write(dir.path().join(name), bytes).unwrap();
        }
        let mut library = Library::create(dir.path(), "Test", kind).unwrap();
        library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
        drop(library);
        let ro = ReadOnlyLibrary::open(dir.path()).unwrap();
        (dir, ro)
    }

    #[test]
    fn estimate_uses_file_sizes_and_the_defaults() {
        let (_dir, library) = library_with(
            "ttrpg",
            &[("a.pdf", 650_000), ("b.pdf", 40_000), ("c.txt", 10)],
        );
        let e = estimate(&library).unwrap();
        assert_eq!(e.files, 2);
        // 650,009 bytes → 3 pages; 40,009 → 1 page (no PDF info without a renderer).
        assert_eq!(e.pages, 4);
        assert_eq!(e.pages_known, 0);
        assert_eq!(e.bytes, 4 * BYTES_PER_PAGE);
        assert_eq!(e.minutes, 1);
        assert!(!e.measured);
        assert_eq!(file_pages(TEXT_TYPES[0], 1, Some(320)), 320);
        assert_eq!(file_pages(TEXT_TYPES[1], 30_000, None), 10);
        assert_eq!(file_pages(TEXT_TYPES[1], 0, None), 1);
        assert_eq!(
            file_pages(TEXT_TYPES[1], 120_000_000, None),
            MAX_ESTIMATED_PAGES
        );
    }

    #[test]
    fn prompt_eligibility_follows_the_rule() {
        let e = |files, pages| Estimate {
            files,
            pages,
            ..Estimate::default()
        };
        assert!(prompt_eligible("ttrpg", &e(1, 10)));
        assert!(prompt_eligible("books", &e(1, 10)));
        assert!(!prompt_eligible("ttrpg", &e(0, 0)));
        assert!(!prompt_eligible("comics", &e(500, 50_000)));
        assert!(!prompt_eligible("documents", &e(19, 1_999)));
        assert!(prompt_eligible("documents", &e(20, 10)));
        assert!(prompt_eligible("documents", &e(2, 2_000)));
    }

    #[test]
    fn the_prompt_flag_is_remembered_per_library() {
        let (_dir, library) = library_with("ttrpg", &[("a.pdf", 1_000)]);
        let e = estimate(&library).unwrap();
        assert!(should_prompt(&library, &e));
        dismiss_prompt(library.id(), library.root()).unwrap();
        assert!(!should_prompt(&library, &e));
        let switch = crate::index::switch(library.id(), library.root());
        assert!(switch.prompt_dismissed && !switch.enabled);
        // Turning on and off keeps the flag.
        set_switch(
            library.id(),
            library.root(),
            Switch {
                enabled: true,
                ..switch
            },
        )
        .unwrap();
        turn_off(library.id(), library.root(), false).unwrap();
        let switch = crate::index::switch(library.id(), library.root());
        assert!(switch.prompt_dismissed && !switch.enabled);
        // Another library is still asked.
        let (_other_dir, other) = library_with("books", &[("b.pdf", 1_000)]);
        assert!(should_prompt(&other, &estimate(&other).unwrap()));
    }

    /// An index folder in `base` owned by `id` at `root`, with `bytes` of data.
    fn fake_index(base: &Path, folder: &str, id: &str, root: &Path, bytes: usize) -> PathBuf {
        let path = base.join(folder);
        std::fs::create_dir_all(&path).unwrap();
        store::write_owner_of(&path, id, &normalize_root(root)).unwrap();
        std::fs::write(path.join(store::DB_FILE), vec![0u8; bytes]).unwrap();
        path
    }

    #[test]
    fn list_and_delete_indexes() {
        crate::home::isolate_for_tests();
        let base = tempfile::tempdir().unwrap();
        let lib_dir = tempfile::tempdir().unwrap();
        let library = Library::create(lib_dir.path(), "Rulebooks", "ttrpg").unwrap();
        let id = library.config().id.clone();
        drop(library);
        let indexes = Indexes::at(base.path());
        assert!(indexes.list().is_empty());
        let gone = base.path().join("gone-root");
        fake_index(base.path(), &id, &id, lib_dir.path(), 5_000);
        fake_index(base.path(), "other", "other", &gone, 1_000);
        set_switch(
            &id,
            lib_dir.path(),
            Switch {
                enabled: true,
                prompt_dismissed: false,
            },
        )
        .unwrap();

        let list = indexes.list();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].folder, id, "largest first");
        assert_eq!(list[0].name.as_deref(), Some("Rulebooks"));
        assert!(list[0].root_exists && list[0].enabled);
        assert!(list[0].bytes >= 5_000);
        assert!(!list[1].root_exists);
        assert_eq!(list[1].name, None);
        assert!(indexes.total_bytes() >= 6_000);
        assert!(entry_for_root(&indexes, lib_dir.path()).is_some());

        // Names that are not a folder of `indexes` are refused.
        assert!(indexes.delete("..").is_err());
        assert!(indexes.delete("a/b").is_err());

        // Deleting one turns indexing off for its library.
        assert!(indexes.delete(&id).unwrap() >= 5_000);
        assert!(!crate::index::switch(&id, lib_dir.path()).enabled);
        assert_eq!(indexes.list().len(), 1);

        let report = indexes.delete_all();
        assert_eq!((report.deleted, report.busy.len()), (1, 0));
        assert!(indexes.list().is_empty());
    }

    #[test]
    fn an_index_being_written_is_not_deleted() {
        crate::home::isolate_for_tests();
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("lib");
        let path = fake_index(base.path(), "busy", "busy", &root, 10);
        let _held = crate::lock::try_lock_file(&path.join(LOCK_FILE))
            .unwrap()
            .unwrap();
        let indexes = Indexes::at(base.path());
        assert!(matches!(indexes.delete("busy"), Err(Error::IndexBusy(_))));
        let report = indexes.delete_all();
        assert_eq!(report.busy, ["busy"]);
        assert!(path.is_dir());
    }

    #[test]
    fn indexes_not_opened_for_90_days_are_deleted() {
        crate::home::isolate_for_tests();
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("lib");
        let old = fake_index(base.path(), "old", "old", &root, 10);
        let fresh = fake_index(base.path(), "fresh", "fresh", &root, 10);
        let open = fake_index(base.path(), "open", "open", &root, 10);
        let day = 24 * 60 * 60;
        touch_folder(&old, store::now() - 91 * day).unwrap();
        touch_folder(&fresh, store::now() - 89 * day).unwrap();
        touch_folder(&open, store::now() - 200 * day).unwrap();
        // A folder without owner.json is never touched (no folder is created).
        touch_folder(&base.path().join("nothing"), store::now()).unwrap();
        assert!(!base.path().join("nothing").exists());

        let indexes = Indexes::at(base.path());
        let deleted = indexes.delete_unused(UNUSED_AFTER, Some(&open));
        assert_eq!(
            deleted
                .iter()
                .map(|e| e.folder.as_str())
                .collect::<Vec<_>>(),
            ["old"]
        );
        assert!(!old.exists() && fresh.is_dir() && open.is_dir());
        assert!(read_opened(&fresh).is_some_and(|t| t < store::now() - 88 * day));
    }

    #[test]
    fn touch_records_the_last_opening_of_an_existing_index_only() {
        let (_dir, library) = library_with("ttrpg", &[("a.pdf", 1_000)]);
        let folder = folder_of(library.id(), library.root()).unwrap();
        touch(library.id(), library.root()).unwrap();
        assert!(!folder.path.exists(), "no index, nothing created");
        drop(TextIndex::open_writer(&library).unwrap());
        touch(library.id(), library.root()).unwrap();
        let at = read_opened(&folder.path).unwrap();
        assert!((store::now() - at).abs() < 5);
    }

    #[test]
    fn turning_off_with_delete_removes_the_index() {
        let (_dir, library) = library_with("ttrpg", &[("a.pdf", 1_000)]);
        set_switch(
            library.id(),
            library.root(),
            Switch {
                enabled: true,
                prompt_dismissed: true,
            },
        )
        .unwrap();
        drop(TextIndex::open_writer(&library).unwrap());
        let folder = folder_of(library.id(), library.root()).unwrap();
        assert!(folder.path.is_dir());
        // Keep: the index stays.
        assert_eq!(turn_off(library.id(), library.root(), false).unwrap(), 0);
        assert!(folder.path.is_dir());
        // Delete: gone, and refused while it is being written.
        let writer = TextIndex::open_writer(&library).unwrap();
        assert!(matches!(
            turn_off(library.id(), library.root(), true),
            Err(Error::IndexBusy(_))
        ));
        drop(writer);
        assert!(turn_off(library.id(), library.root(), true).unwrap() > 0);
        assert!(!folder.path.exists());
        assert!(!crate::index::switch(library.id(), library.root()).enabled);
    }

    #[test]
    fn measured_figures_replace_the_defaults() {
        let (_dir, library) = library_with("ttrpg", &[("a.pdf", 1_000)]);
        let index = TextIndex::open_writer(&library).unwrap();
        record_speed(&index, 0, Duration::from_secs(1)).unwrap();
        record_speed(&index, 600, Duration::from_secs(30)).unwrap();
        record_speed(&index, 600, Duration::from_secs(30)).unwrap();
        drop(index);
        let e = estimate(&library).unwrap();
        assert!(e.measured);
        assert_eq!(e.pages_per_minute, 1_200);
        // Too few pages stored to measure the size: the default stays.
        assert_eq!(e.bytes_per_page, BYTES_PER_PAGE);
    }

    #[test]
    fn unused_text_is_purged_at_once_on_request() {
        use crate::index::store::{NewDoc, NewUnit};
        let (dir, library) = library_with("ttrpg", &[("a.pdf", 1_000)]);
        let live = ContentHash::from(blake3::hash(
            &std::fs::read(dir.path().join("a.pdf")).unwrap(),
        ));
        let gone = ContentHash::from(blake3::hash(b"a file that left the library"));
        let doc = |hash| NewDoc {
            hash,
            kind: "pdf",
            text_version: crate::index::TEXT_VERSION,
            lang: None,
            watermark_lines: 0,
            units: vec![NewUnit {
                n: 0,
                label: None,
                heading: None,
                text: "ice dragon".into(),
                needs_ocr: false,
                quality_ok: true,
                ..NewUnit::default()
            }],
            outline: Vec::new(),
        };
        assert_eq!(
            purge_unused(&library).unwrap(),
            0,
            "no index: nothing to do"
        );
        let mut index = TextIndex::open_writer(&library).unwrap();
        index.write_doc(&doc(live)).unwrap();
        index.write_doc(&doc(gone)).unwrap();
        drop(index);
        let overview = overview(&library).unwrap();
        assert_eq!(overview.status.documents, 2);
        assert_eq!(
            overview.coverage.pages_done, 1,
            "only content still here counts"
        );
        assert_eq!(
            overview.looks_scanned, 2,
            "ten characters a page look scanned"
        );
        assert_eq!(purge_unused(&library).unwrap(), 1);
        let index = TextIndex::open_reader(&library).unwrap().unwrap();
        assert!(index.doc(&live).unwrap().is_some());
        assert!(index.doc(&gone).unwrap().is_none());
    }
}
