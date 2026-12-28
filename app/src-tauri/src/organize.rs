//! Organize (design §8): maps the core's `Plan`, journals and filing reports onto the
//! frontend's `PlanPreview`, `HistoryEntry` and `FilingResult`, in plain words, and
//! reports progress as `plan://progress` events.

use crate::{
    dto::{
        FailedMove, FilingResult, HistoryEntry, PlanCollision, PlanGroup, PlanLeft, PlanMove,
        PlanPreview, PlanProgress,
    },
    items::db_err,
    recent::iso_from_unix,
};
use archivist_core::{
    Catalog, FilingMode, FilingProgress, FilingReport, JournalState, LibraryConfig, Plan,
    PlanScope, Roots,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Runtime};

pub const PLAN_EVENT: &str = "plan://progress";
pub const STALE: &str = "This preview is out of date. Please review it again.";
pub const INTERRUPTED: &str =
    "An earlier organize was interrupted. Finish it or put everything back first (you'll find it in History).";
pub const PANIC: &str =
    "Something went wrong while organizing. Nothing was overwritten; please check History.";
const EMIT_EVERY: Duration = Duration::from_millis(100);

type Res<T> = Result<T, String>;

pub fn is_pending(h: &archivist_core::HistoryEntry) -> bool {
    matches!(h.state, JournalState::Applying | JournalState::Undoing)
}

/// The start of the question asked before finishing (or putting back) an organize that
/// another computer, or an older version, started (`Error::JournalForeign`). The webview
/// recognises it, asks, and calls `journal_adopt` on yes.
pub const FOREIGN_PREFIX: &str = "This organize was started on ";

/// "This organize was started on STUDIO-PC. Finish it here?"
pub fn foreign(host: Option<&str>) -> String {
    let host = host
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .unwrap_or("another computer or by an older version of Archivist");
    format!("{FOREIGN_PREFIX}{host}. Finish it here?")
}

/// A journal that can't be read or trusted blocks organizing, undo, scans and
/// placing (it names the file).
pub fn invalid_journal(detail: &str) -> String {
    format!(
        "Archivist can't read the record of an earlier organize ({detail}). Until that is sorted out, nothing is moved, scanned or placed. Your files are safe. Moving that file out of the library's .archivist/journal folder lets Archivist carry on."
    )
}

/// Core filing errors as plain sentences.
pub fn filing_err(e: archivist_core::Error) -> String {
    use archivist_core::Error as E;
    match e {
        E::OrganizePending { .. } => INTERRUPTED.into(),
        E::Conflict(msg) if msg.contains("interrupted") => INTERRUPTED.into(),
        E::Conflict(msg) if msg.contains("cannot be undone") => {
            "This organize can't be undone any more.".into()
        }
        E::Conflict(msg) if msg.contains("not interrupted") => {
            "This organize has already been finished. Try refreshing.".into()
        }
        E::JournalNotFound(_) => "That organize run no longer exists. Try refreshing.".into(),
        E::InvalidJournal(detail) => invalid_journal(&detail),
        E::JournalForeign { host, .. } => foreign(host.as_deref()),
        E::InvalidTemplate(msg) => format!(
            "The file name template in the library settings isn't valid ({msg}). Please fix it in Settings."
        ),
        other => format!("Archivist couldn't finish organizing ({other})."),
    }
}

/// [`filing_err`] for the folders Organize left behind.
pub fn leftovers_err(e: archivist_core::Error) -> String {
    use archivist_core::Error as E;
    match e {
        E::OrganizePending { .. } | E::InvalidJournal(_) | E::JournalForeign { .. } => {
            filing_err(e)
        }
        other => format!("Archivist couldn't finish that ({other})."),
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub fn history_entry(h: &archivist_core::HistoryEntry) -> HistoryEntry {
    let catalog_only = h.mode == FilingMode::CatalogOnly;
    let (status, interrupted) = match h.state {
        JournalState::Applying => ("interrupted", Some("organize")),
        JournalState::Undoing => ("interrupted", Some("undo")),
        JournalState::Undone => ("undone", None),
        JournalState::Complete if h.failed > 0 => ("partial", None),
        JournalState::Complete => ("applied", None),
    };
    let summary = match (status, catalog_only) {
        ("interrupted", _) if interrupted == Some("undo") => {
            "Interrupted while putting files back".to_owned()
        }
        ("interrupted", true) => "Interrupted while sorting items".to_owned(),
        ("interrupted", false) => format!(
            "Interrupted after moving {}",
            plural(h.moved, "file", "files")
        ),
        ("undone", true) => format!("Undid sorting {}", plural(h.items, "item", "items")),
        (_, true) => format!(
            "Sorted {} inside Archivist",
            plural(h.items, "item", "items")
        ),
        _ => h.summary.clone(),
    };
    HistoryEntry {
        id: h.id.clone(),
        applied_at: iso_from_unix(u64::try_from(h.created).unwrap_or(0)),
        moves: h.moved as u64,
        failed: h.failed as u64,
        items: h.items as u64,
        status,
        interrupted,
        catalog_only,
        summary,
    }
}

pub fn result(
    report: &FilingReport,
    history: &[archivist_core::HistoryEntry],
) -> Res<FilingResult> {
    let entry = history
        .iter()
        .find(|h| h.id == report.journal_id)
        .map(history_entry)
        .ok_or("That organize run no longer exists. Try refreshing.")?;
    Ok(FilingResult {
        entry,
        moved: report.moved as u64,
        restored: report.restored as u64,
        failed: report
            .failed
            .iter()
            .map(|(path, message)| FailedMove {
                path: path.clone(),
                message: message.clone(),
            })
            .collect(),
        cancelled: report.cancelled,
    })
}

fn collision_reason(reason: &str) -> String {
    match reason {
        "several files would get this name" => {
            "Two or more files would get the same name here.".into()
        }
        "another file stays at this path" => {
            "Another file with this name stays where it is.".into()
        }
        "a file already exists at this path" => "A file with this name is already there.".into(),
        other => crate::review::sentence_case(other),
    }
}

fn skipped_reason(reason: &str) -> String {
    if reason == archivist_core::plan::CLOUD_REASON {
        "Online only. Make it available offline to organize it.".into()
    } else if reason == "file is missing" {
        "The file can't be found.".into()
    } else if let Some(needs) = reason.strip_prefix("the fallback template needs ") {
        format!("Not enough details to name it (needs {needs}).")
    } else {
        crate::review::sentence_case(reason)
    }
}

fn mode_id(mode: FilingMode) -> &'static str {
    match mode {
        FilingMode::Move => "move",
        FilingMode::CatalogOnly => "catalog-only",
    }
}

/// The preview of `plan`: moves grouped by destination folder, and everything that
/// stays behind, in plain words.
pub fn preview(reader: &Catalog, plan: &Plan) -> Res<PlanPreview> {
    let titles: HashMap<&str, &str> = plan
        .items
        .iter()
        .map(|i| (i.uid.as_str(), i.title.as_str()))
        .collect();
    let title = |uid: &str| titles.get(uid).copied().unwrap_or(uid).to_owned();
    let new_folders: HashSet<&str> = plan.new_folders.iter().map(String::as_str).collect();
    let mut groups: BTreeMap<String, Vec<PlanMove>> = BTreeMap::new();
    let mut bytes = 0;
    for m in &plan.moves {
        let size = reader
            .location_get(&m.from)
            .map_err(db_err)?
            .map_or(0, |l| l.size);
        bytes += size;
        let folder = m.to.rfind('/').map_or("", |i| &m.to[..i]).to_owned();
        groups.entry(folder).or_default().push(PlanMove {
            item_uid: m.item_uid.clone(),
            title: title(&m.item_uid),
            from: m.from.clone(),
            to: m.to.clone(),
            size,
        });
    }
    let moving: HashSet<&str> = plan.moves.iter().map(|m| m.item_uid.as_str()).collect();
    let ready = plan
        .items
        .iter()
        .filter(|i| !i.blocked && (moving.contains(i.uid.as_str()) || i.status != "filed"))
        .count() as u64;
    // Titles of items that are not in `plan.items` (blocked ones are listed there too).
    let mut collisions = Vec::new();
    for c in &plan.collisions {
        collisions.push(PlanCollision {
            target: c.to.clone(),
            titles: c.items.iter().map(|u| title(u)).collect(),
            reason: collision_reason(&c.reason),
        });
    }
    Ok(PlanPreview {
        id: plan.id.clone(),
        mode: mode_id(plan.mode),
        move_count: plan.moves.len() as u64,
        bytes,
        new_folders: plan.new_folders.len() as u64,
        ready,
        groups: groups
            .into_iter()
            .map(|(folder, moves)| PlanGroup {
                new: new_folders.contains(folder.as_str()),
                folder,
                moves,
            })
            .collect(),
        collisions,
        duplicates: plan
            .duplicates
            .iter()
            .map(|d| PlanLeft {
                item_uid: d.item_uid.clone(),
                title: title(&d.item_uid),
                path: Some(d.path.clone()),
                reason: String::new(),
            })
            .collect(),
        skipped: plan
            .skipped
            .iter()
            .map(|s| PlanLeft {
                item_uid: s.item_uid.clone(),
                title: title(&s.item_uid),
                path: s.path.clone(),
                reason: skipped_reason(&s.reason),
            })
            .collect(),
    })
}

/// Filed items whose files are not where the template says (they need Organize
/// again, e.g. after a template change). Always 0 in catalog-only mode, where files
/// never move. Built from the query connection, so it works while a scan runs.
pub fn to_organize(reader: &Catalog, config: &LibraryConfig, roots: &Roots) -> u64 {
    if config.filing.mode == FilingMode::CatalogOnly {
        return 0;
    }
    let Ok(plan) = archivist_core::plan::plan_build(reader, config, roots, &PlanScope::All) else {
        return 0;
    };
    let moving: HashSet<&str> = plan.moves.iter().map(|m| m.item_uid.as_str()).collect();
    plan.items
        .iter()
        .filter(|i| i.status == "filed" && moving.contains(i.uid.as_str()))
        .count() as u64
}

/// Sends `plan://progress` for one run, at most ~10 times per second.
pub struct Progress<R: Runtime> {
    app: AppHandle<R>,
    session: u64,
    plan_id: String,
    phase: &'static str,
    last: Mutex<Option<Instant>>,
}

impl<R: Runtime> Progress<R> {
    pub fn new(app: &AppHandle<R>, session: u64, plan_id: &str, phase: &'static str) -> Self {
        Progress {
            app: app.clone(),
            session,
            plan_id: plan_id.to_owned(),
            phase,
            last: Mutex::new(None),
        }
    }

    fn send(
        &self,
        done: u64,
        total: u64,
        current: Option<String>,
        phase: &'static str,
        error: Option<String>,
    ) {
        let _ = self.app.emit(
            PLAN_EVENT,
            PlanProgress {
                session: self.session,
                plan_id: self.plan_id.clone(),
                done,
                total,
                current,
                phase,
                error,
            },
        );
    }

    pub fn update(&self, p: FilingProgress) {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let due = p.done == p.total || last.is_none_or(|t| t.elapsed() >= EMIT_EVERY);
        if !due {
            return;
        }
        *last = Some(Instant::now());
        drop(last);
        self.send(p.done, p.total, p.current_path, self.phase, None);
    }

    /// The terminal event.
    pub fn finish(&self, outcome: &Res<FilingResult>) {
        match outcome {
            Ok(r) => {
                let n = r.moved.max(r.restored);
                let phase = if r.cancelled { "cancelled" } else { "done" };
                self.send(n, n, None, phase, None);
            }
            Err(e) => self.send(0, 0, None, "error", Some(e.clone())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_reasons() {
        assert_eq!(
            skipped_reason("the fallback template needs publisher, series"),
            "Not enough details to name it (needs publisher, series)."
        );
        assert_eq!(
            collision_reason("a file already exists at this path"),
            "A file with this name is already there."
        );
        assert_eq!(collision_reason("odd thing"), "Odd thing.");
    }
}
