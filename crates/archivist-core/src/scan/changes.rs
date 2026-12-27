//! Whether something a folder watcher reported matters: a scan would find a difference.
//!
//! Watchers report far more than that: every write of a file being copied, a changed
//! attribute, and Archivist's own work (Organize, a cloud download). Each reported path is
//! compared with the catalog the way a scan does, by size and modification time, without
//! reading the file. A file still being written waits until it stays the same.

use super::walk::{self, Filter, Stat};
use crate::{catalog::Catalog, folders::Roots, library::ScanConfig, Result};
use rusqlite::OptionalExtension;
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// More reported paths than this at once: just scan.
const MANY: usize = 5_000;

/// Longest that finished changes wait for files that are still being written.
const LONGEST_WAIT: Duration = Duration::from_secs(120);

/// Reported paths that were not looked at yet, or are still changing.
#[derive(Debug, Default)]
pub struct Changes {
    /// Path → what it looked like at the last look (`None`: not looked at).
    paths: HashMap<PathBuf, Option<Look>>,
    /// Something changed that no path says (events were lost, a folder came back).
    whole: bool,
    /// Since when something finished is waiting for the rest.
    ready_since: Option<Instant>,
}

/// Files and their stats, to see whether they still change.
type Look = Vec<(String, u64, i64)>;

enum Verdict {
    /// The catalog says the same, or the scan would leave it out.
    Same,
    /// Different, and it can be read.
    Changed,
    /// Different, but still being written.
    Writing(Look),
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty() && !self.whole
    }

    /// `path` was created, changed, renamed or deleted.
    pub fn report(&mut self, path: PathBuf) {
        if self.paths.len() >= MANY {
            self.report_all();
        }
        if !self.whole {
            self.paths.insert(path, None);
        }
    }

    /// Anything may have changed.
    pub fn report_all(&mut self) {
        self.whole = true;
        self.paths.clear();
    }

    /// Look at the reported paths: whether a scan is worth it now. Those that make no
    /// difference are dropped, and so are all the others once this says yes. Call it again
    /// after a few seconds while [`Changes::is_empty`] is false.
    pub fn settle(
        &mut self,
        catalog: &Catalog,
        roots: &Roots,
        config: &ScanConfig,
    ) -> Result<bool> {
        let filter = Filter::new(config)?;
        let mut writing = HashMap::new();
        let mut changed = self.whole;
        if !self.whole {
            for (path, before) in std::mem::take(&mut self.paths) {
                match look(catalog, roots, &filter, &path, before.as_ref())? {
                    Verdict::Same => {}
                    Verdict::Changed => changed = true,
                    Verdict::Writing(now) => {
                        writing.insert(path, Some(now));
                    }
                }
            }
        }
        changed |= self.ready_since.is_some();
        self.paths = writing;
        if !changed {
            return Ok(false);
        }
        let since = *self.ready_since.get_or_insert_with(Instant::now);
        if !self.whole && !self.paths.is_empty() && since.elapsed() < LONGEST_WAIT {
            return Ok(false);
        }
        self.whole = false;
        self.ready_since = None;
        Ok(true)
    }
}

fn look(
    catalog: &Catalog,
    roots: &Roots,
    filter: &Filter,
    path: &Path,
    before: Option<&Look>,
) -> Result<Verdict> {
    let Some((rel, path)) = roots.locate(path) else {
        return Ok(Verdict::Same);
    };
    if fs::symlink_metadata(&path).is_err() {
        // Gone: it matters when the catalog has it, or something in it.
        return Ok(if known_under(catalog, &rel)? {
            Verdict::Changed
        } else {
            Verdict::Same
        });
    }
    let mut now: Look = Vec::new();
    let mut busy = false;
    for file in walk::stats_at(roots, filter, &path, &rel) {
        if differs(catalog, &file)? {
            busy |= !file.placeholder && in_use(&file.abs);
            now.push((file.rel, file.size, file.mtime));
        }
    }
    Ok(if now.is_empty() {
        Verdict::Same
    } else if busy || before != Some(&now) {
        Verdict::Writing(now)
    } else {
        Verdict::Changed
    })
}

/// Whether a scan would record `file` differently from what the catalog says.
fn differs(catalog: &Catalog, file: &Stat) -> Result<bool> {
    let known = catalog
        .conn()
        .prepare_cached("SELECT size, mtime, state FROM locations WHERE path = ?1")?
        .query_row([&file.rel], |r| {
            Ok((
                r.get::<_, u64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .optional()?;
    Ok(match known {
        // The scan leaves empty files out.
        None => file.size > 0 || file.placeholder,
        Some((size, mtime, state)) => match state.as_str() {
            // Online-only: only that it was downloaded matters.
            "pending" => !file.placeholder,
            "present" => file.placeholder || (size, mtime) != (file.size, file.mtime),
            _ => true,
        },
    })
}

/// Whether the catalog has a file at `rel` or in it that it thinks is there.
fn known_under(catalog: &Catalog, rel: &str) -> Result<bool> {
    // '0' is the character after '/': the range is everything in the folder.
    Ok(catalog
        .conn()
        .prepare_cached(
            "SELECT 1 FROM locations WHERE state IN ('present', 'pending')
             AND (path = ?1 OR (path > ?1 || '/' AND path < ?1 || '0')) LIMIT 1",
        )?
        .exists([rel])?)
}

/// Whether another program is writing the file (Windows refuses to open it then).
fn in_use(path: &Path) -> bool {
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    cfg!(windows)
        && fs::File::open(path)
            .is_err_and(|e| matches!(e.raw_os_error(), Some(SHARING_VIOLATION | LOCK_VIOLATION)))
}

/// The folders to watch: those of the library that are there now.
pub fn watched(roots: &Roots) -> BTreeSet<PathBuf> {
    std::iter::once(Some(roots.main()))
        .chain(roots.extra().map(|(_, path)| path))
        .flatten()
        .filter(|p| p.is_dir())
        .map(Path::to_owned)
        .collect()
}
