//! Filing journals (design §8): `.archivist/journal/<plan-id>.json`, written and synced
//! before any file is touched and updated as moves complete, so an interrupted apply or
//! undo can be resumed or rolled back, and applied plans can be undone later.

use crate::{
    hash::ContentHash,
    library::{write_atomic, FilingMode},
    plan::{parent_of, plural},
    Error, Result,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Folder of the journals inside `.archivist/`.
pub const JOURNAL_DIR: &str = "journal";
/// Journal format written by this build.
pub const JOURNAL_FORMAT: u32 = 1;

/// Where a journal stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalState {
    /// Being applied (or interrupted while applying).
    Applying,
    /// Applied; can be undone.
    Complete,
    /// Being undone (or interrupted while undoing).
    Undoing,
    /// Undone.
    Undone,
}

/// Where one move stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryState {
    Pending,
    Done,
    Failed,
    /// Done, then reversed.
    Undone,
}

/// One file move (or one half of a move through a temporary name).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub item_uid: String,
    pub hash: ContentHash,
    /// Catalog path before.
    pub from: String,
    /// On-disk spelling of `from` when it differs (Unicode normalization).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_disk: Option<String>,
    pub to: String,
    /// `from` or `to` is a temporary name (case-only renames, cycles).
    #[serde(default)]
    pub temp: bool,
    pub state: EntryState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// A cross-volume copy in progress: the partial copy this run is writing
    /// (`…/.archivist-part-<random>.tmp`). Recorded before the file is created, so an
    /// interrupted run can remove it (review O6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// A cross-volume copy this run published at this path (the move's destination,
    /// in the direction being run) whose source is not deleted yet. Only with this
    /// record may a resumed run delete the source of a destination that already holds
    /// the content (review O4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copied_to: Option<String>,
}

impl Entry {
    /// Every path the entry names (for validation).
    fn paths(&self) -> impl Iterator<Item = &str> {
        [Some(&self.from), self.from_disk.as_ref(), Some(&self.to)]
            .into_iter()
            .chain([self.part.as_ref(), self.copied_to.as_ref()])
            .flatten()
            .map(String::as_str)
    }
}

/// An item touched by a journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalItem {
    pub uid: String,
    /// Status before applying, restored by undo.
    pub prev_status: String,
    /// All the item's files were planned; it becomes `filed` when all moves succeed.
    pub complete: bool,
    /// Set to `filed` by this journal.
    #[serde(default)]
    pub filed: bool,
}

/// A journal file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Journal {
    pub format: u32,
    pub id: String,
    /// Order of creation within the library (1, 2, …).
    #[serde(default)]
    pub seq: u64,
    /// Unix seconds.
    pub created: i64,
    pub finished: Option<i64>,
    pub state: JournalState,
    pub mode: FilingMode,
    pub entries: Vec<Entry>,
    pub items: Vec<JournalItem>,
    /// Folders removed because they were left empty (relative).
    #[serde(default)]
    pub removed_folders: Vec<String>,
    #[serde(default)]
    pub undone_at: Option<i64>,
    /// Id of the library that wrote it (`library.toml` `id`); a journal of another
    /// library is refused (review O2). Missing in journals of older versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_id: Option<String>,
    /// [`crate::stamp::machine_id`] of the computer that wrote it (or adopted it with
    /// [`crate::Library::journal_adopt`]): resume and rollback of a journal written
    /// elsewhere need the user's confirmation first ([`Error::JournalForeign`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    /// Name of that computer, for the confirmation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

/// One applied plan, for the history screen.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HistoryEntry {
    pub id: String,
    pub created: i64,
    pub finished: Option<i64>,
    pub state: JournalState,
    pub mode: FilingMode,
    /// Files moved (and still moved, unless undone).
    pub moved: usize,
    pub failed: usize,
    pub items: usize,
    pub undone: bool,
    /// "Moved 132 files into 14 folders".
    pub summary: String,
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// `("20261121", "153012")` for a Unix time (UTC).
pub(crate) fn utc_parts(secs: i64) -> (String, String) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        format!("{year:04}{month:02}{day:02}"),
        format!("{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60),
    )
}

/// `"2026-11-21T15:30:12Z"` for a Unix time (UTC, ISO 8601).
pub fn iso_utc(secs: i64) -> String {
    let (date, time) = utc_parts(secs);
    format!(
        "{}-{}-{}T{}:{}:{}Z",
        &date[..4],
        &date[4..6],
        &date[6..],
        &time[..2],
        &time[2..4],
        &time[4..]
    )
}

impl Journal {
    /// Moves that are done, without the temporary halves.
    fn moved_entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(|e| e.state == EntryState::Done && !crate::filing::is_temp_name(&e.to))
    }

    pub fn failed(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.state == EntryState::Failed)
            .count()
    }

    /// Not finished: offered for resume or rollback.
    pub fn is_pending(&self) -> bool {
        matches!(self.state, JournalState::Applying | JournalState::Undoing)
    }

    pub fn summary(&self) -> String {
        let moved: Vec<&Entry> = self.moved_entries().collect();
        let undone = self
            .entries
            .iter()
            .filter(|e| e.state == EntryState::Undone && !crate::filing::is_temp_name(&e.to))
            .count();
        let mut text = match self.mode {
            FilingMode::CatalogOnly => {
                let n = self.items.iter().filter(|i| i.filed).count().max(
                    if self.state == JournalState::Undone {
                        self.items.len()
                    } else {
                        0
                    },
                );
                format!("Filed {n} {} (catalog only)", plural(n, "item", "items"))
            }
            FilingMode::Move if self.state == JournalState::Undone => {
                format!("Moved {undone} {} back", plural(undone, "file", "files"))
            }
            FilingMode::Move => {
                let folders: BTreeSet<&str> = moved.iter().map(|e| parent_of(&e.to)).collect();
                format!(
                    "Moved {} {} into {} {}",
                    moved.len(),
                    plural(moved.len(), "file", "files"),
                    folders.len(),
                    plural(folders.len(), "folder", "folders")
                )
            }
        };
        let failed = self.failed();
        if failed > 0 {
            text += &format!(", {failed} failed");
        }
        text
    }

    pub fn history_entry(&self) -> HistoryEntry {
        HistoryEntry {
            id: self.id.clone(),
            created: self.created,
            finished: self.finished,
            state: self.state,
            mode: self.mode,
            moved: self.moved_entries().count(),
            failed: self.failed(),
            items: self.items.len(),
            undone: self.state == JournalState::Undone,
            summary: self.summary(),
        }
    }
}

/// The journal folder of a library.
pub(crate) fn dir(meta_dir: &Path) -> PathBuf {
    meta_dir.join(JOURNAL_DIR)
}

fn file_for(meta_dir: &Path, id: &str) -> Result<PathBuf> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(Error::JournalNotFound(id.to_owned()));
    }
    Ok(dir(meta_dir).join(format!("{id}.json")))
}

/// Write (replace) a journal and sync it and its folder (and, when the journal folder
/// is created, its parent).
pub(crate) fn save(meta_dir: &Path, journal: &Journal) -> Result<()> {
    let folder = dir(meta_dir);
    if !folder.is_dir() {
        fs::create_dir_all(&folder)?;
        crate::filing::fsops::sync_dir(meta_dir);
    }
    let text = serde_json::to_vec_pretty(journal).expect("journal serializes");
    write_atomic(&file_for(meta_dir, &journal.id)?, &text)
}

/// Parse and check a journal file's bytes; `name` is the file's id (its name without
/// `.json`). Refused (review O2, O8): unparseable, a newer format, an inner id other
/// than the file name, or any path that is not a plain path inside the library.
fn parse(name: &str, text: &[u8]) -> Result<Journal> {
    let journal: Journal = serde_json::from_slice(text)
        .map_err(|e| Error::InvalidJournal(format!("{name}.json: {e}")))?;
    if journal.format > JOURNAL_FORMAT {
        return Err(Error::InvalidJournal(format!(
            "{name}.json has format {} (this version supports {JOURNAL_FORMAT})",
            journal.format
        )));
    }
    if journal.id != name {
        return Err(Error::InvalidJournal(format!(
            "{name}.json holds the journal of plan {}",
            journal.id
        )));
    }
    let safe = crate::filing::fsops::is_safe_rel;
    let bad = journal
        .entries
        .iter()
        .flat_map(Entry::paths)
        .chain(journal.removed_folders.iter().map(String::as_str))
        .find(|p| !safe(p));
    if let Some(bad) = bad {
        return Err(Error::InvalidJournal(format!(
            "{name}.json names the path {bad:?}, which is not inside the library"
        )));
    }
    Ok(journal)
}

pub(crate) fn load(meta_dir: &Path, id: &str) -> Result<Journal> {
    let path = file_for(meta_dir, id)?;
    let text = match fs::read(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::JournalNotFound(id.to_owned()))
        }
        Err(e) => return Err(e.into()),
    };
    parse(id, &text)
}

/// The next journal sequence number.
pub(crate) fn next_seq(meta_dir: &Path) -> Result<u64> {
    Ok(load_all(meta_dir)?.first().map_or(0, |j| j.seq) + 1)
}

/// A journal file that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unreadable {
    /// File name in `.archivist/journal/`.
    pub file: String,
    pub error: String,
}

impl Unreadable {
    /// Why work is blocked, for the user.
    pub fn message(&self) -> String {
        format!(
            "the Organize record .archivist/journal/{} can't be used ({}); it may belong to \
             an interrupted Organize run. Move it out of that folder to continue",
            self.file, self.error
        )
    }
}

/// The journal folder's contents.
#[derive(Debug, Default)]
pub(crate) struct Listing {
    /// Readable journals, newest first.
    pub journals: Vec<Journal>,
    /// Files that cannot be read, parsed or trusted. They may be an interrupted run:
    /// work waits until the user deals with them (review O8).
    pub unreadable: Vec<Unreadable>,
    /// Copies of a journal under another name (a sync client's conflict copy): ignored,
    /// but reported.
    pub strays: Vec<String>,
}

/// Read the journal folder (see [`Listing`]).
pub(crate) fn list(meta_dir: &Path) -> Result<Listing> {
    let entries = match fs::read_dir(dir(meta_dir)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Listing::default()),
        Err(e) => return Err(e.into()),
    };
    let mut out = Listing::default();
    for entry in entries {
        let entry = entry?;
        let file = entry.file_name().to_string_lossy().into_owned();
        let Some(name) = file.strip_suffix(".json") else {
            continue;
        };
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let parsed = fs::read(entry.path())
            .map_err(Error::from)
            .and_then(|text| parse(name, &text));
        match parsed {
            Ok(journal) => out.journals.push(journal),
            Err(e) => {
                // A readable copy of another journal under a different name: a sync
                // client's conflict copy. The real file is authoritative.
                let inner = fs::read(entry.path())
                    .ok()
                    .and_then(|t| serde_json::from_slice::<Journal>(&t).ok())
                    .filter(|j| j.id != name && j.format <= JOURNAL_FORMAT);
                if inner.is_some() {
                    tracing::warn!(%file, "ignoring a copy of a journal under another name");
                    out.strays.push(file);
                } else {
                    tracing::warn!(%file, error = %e, "unreadable journal");
                    let error = match e {
                        Error::InvalidJournal(msg) => msg,
                        other => other.to_string(),
                    };
                    out.unreadable.push(Unreadable { file, error });
                }
            }
        }
    }
    out.journals.sort_by(|a, b| {
        (b.seq, b.created)
            .cmp(&(a.seq, a.created))
            .then(b.id.cmp(&a.id))
    });
    out.unreadable.sort_by(|a, b| a.file.cmp(&b.file));
    out.strays.sort();
    Ok(out)
}

/// All readable journals, newest first (see [`list`] for the others).
pub(crate) fn load_all(meta_dir: &Path) -> Result<Vec<Journal>> {
    Ok(list(meta_dir)?.journals)
}

/// What must be dealt with before Organize, a scan or an assignment may go ahead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Blocker {
    /// An interrupted apply or undo (journal id).
    Pending(String),
    /// A journal file that cannot be used; the message names it.
    Unreadable(String),
}

impl Blocker {
    pub fn into_error(self) -> Error {
        match self {
            Blocker::Pending(id) => Error::OrganizePending { id },
            Blocker::Unreadable(message) => Error::InvalidJournal(message),
        }
    }
}

/// The first blocker in `listing`, ignoring the journal `except`.
pub(crate) fn blocker(listing: &Listing, except: Option<&str>) -> Option<Blocker> {
    listing
        .journals
        .iter()
        .find(|j| j.is_pending() && Some(j.id.as_str()) != except)
        .map(|j| Blocker::Pending(j.id.clone()))
        .or_else(|| {
            listing
                .unreadable
                .first()
                .map(|u| Blocker::Unreadable(u.message()))
        })
}

/// The filing history of the library at `root`, newest first, read from its journals
/// without opening the library (no lock, no catalog): safe to call while another
/// thread or process has it open. [`crate::Error::NotLibrary`] if `root` is not a
/// library.
pub fn history_at(root: &Path) -> Result<Vec<HistoryEntry>> {
    let meta = root.join(crate::library::META_DIR);
    if !meta.join(crate::library::CONFIG_FILE).is_file() {
        return Err(Error::NotLibrary(root.to_owned()));
    }
    Ok(load_all(&meta)?
        .iter()
        .map(Journal::history_entry)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_dates() {
        assert_eq!(utc_parts(0), ("19700101".into(), "000000".into()));
        assert_eq!(
            utc_parts(1_795_000_000),
            ("20261118".into(), "110640".into())
        );
        assert_eq!(utc_parts(951_782_400), ("20000229".into(), "000000".into()));
    }

    #[test]
    fn ids_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            load(dir.path(), "../x"),
            Err(Error::JournalNotFound(_))
        ));
        assert!(matches!(
            load(dir.path(), "abc"),
            Err(Error::JournalNotFound(_))
        ));
    }
}
