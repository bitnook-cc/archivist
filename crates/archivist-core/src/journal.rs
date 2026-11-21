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

/// Write (replace) a journal and sync it and its folder.
pub(crate) fn save(meta_dir: &Path, journal: &Journal) -> Result<()> {
    let folder = dir(meta_dir);
    fs::create_dir_all(&folder)?;
    let text = serde_json::to_vec_pretty(journal).expect("journal serializes");
    write_atomic(&file_for(meta_dir, &journal.id)?, &text)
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
    let journal: Journal =
        serde_json::from_slice(&text).map_err(|e| Error::InvalidJournal(format!("{id}: {e}")))?;
    if journal.format > JOURNAL_FORMAT {
        return Err(Error::InvalidJournal(format!(
            "{id} has format {} (this version supports {JOURNAL_FORMAT})",
            journal.format
        )));
    }
    Ok(journal)
}

/// The next journal sequence number.
pub(crate) fn next_seq(meta_dir: &Path) -> Result<u64> {
    Ok(load_all(meta_dir)?.first().map_or(0, |j| j.seq) + 1)
}

/// All readable journals, newest first. Unreadable files are skipped with a log line.
pub(crate) fn load_all(meta_dir: &Path) -> Result<Vec<Journal>> {
    let entries = match fs::read_dir(dir(meta_dir)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut journals = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".json") else {
            continue;
        };
        match load(meta_dir, id) {
            Ok(journal) => journals.push(journal),
            Err(e) => tracing::warn!(%name, error = %e, "skipping unreadable journal"),
        }
    }
    journals.sort_by(|a, b| {
        (b.seq, b.created)
            .cmp(&(a.seq, a.created))
            .then(b.id.cmp(&a.id))
    });
    Ok(journals)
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
