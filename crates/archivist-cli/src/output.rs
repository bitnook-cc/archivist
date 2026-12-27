//! Human-readable output for the CLI.

use archivist_core::{
    catalog::{DuplicateGroup, ItemSummary, Stats},
    thumbs::ThumbProgress,
    AnalysisPhase, AnalysisProgress, AnalysisSink, AnalyzeReport, FilingProgress, FilingReport,
    FilingSink, HistoryEntry, Plan, ProgressSink, ScanPhase, ScanProgress, ScanReport, Suggestion,
    ThumbSink, TreeNode, HIGH_CONFIDENCE,
};
use std::{
    io::{IsTerminal, Write},
    sync::Mutex,
    time::{Duration, Instant},
};

/// Minimum time between two progress lines.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
/// Longest path shown in the progress line.
const PROGRESS_PATH_CHARS: usize = 60;

/// Single-line progress on stderr, only when stderr is a terminal.
pub struct StderrProgress {
    enabled: bool,
    last: Mutex<Option<Instant>>,
}

impl StderrProgress {
    pub fn new() -> Self {
        StderrProgress {
            enabled: std::io::stderr().is_terminal(),
            last: Mutex::new(None),
        }
    }

    /// Erase the progress line.
    pub fn clear(&self) {
        if self.enabled {
            eprint!("\r\x1b[2K");
        }
    }
}

impl StderrProgress {
    /// Draw one progress line, at most every [`PROGRESS_INTERVAL`].
    pub(crate) fn show(&self, counts: &str, path: Option<&str>, finished_phase: bool) {
        if !self.enabled {
            return;
        }
        let Ok(mut last) = self.last.lock() else {
            return;
        };
        let now = Instant::now();
        if last.is_some_and(|t| now - t < PROGRESS_INTERVAL) && !finished_phase {
            return;
        }
        *last = Some(now);
        let path = path.map(tail).unwrap_or_default();
        let mut err = std::io::stderr().lock();
        let _ = write!(err, "\r\x1b[2K{counts}  {path}");
        let _ = err.flush();
    }
}

impl ProgressSink for StderrProgress {
    fn progress(&self, update: ScanProgress) {
        let counts = match update.phase {
            ScanPhase::Walking => format!("listing   {}", update.done),
            ScanPhase::Hashing => format!("hashing   {}/{}", update.done, update.total),
            ScanPhase::Finishing => "finishing".to_owned(),
        };
        let finished = update.total > 0 && update.done == update.total;
        self.show(&counts, update.current_path.as_deref(), finished);
    }
}

impl AnalysisSink for StderrProgress {
    fn progress(&self, update: AnalysisProgress) {
        let counts = match update.phase {
            AnalysisPhase::Extracting => format!("reading   {}/{}", update.done, update.total),
            AnalysisPhase::Grouping => "grouping".to_owned(),
            AnalysisPhase::Resolving => format!("resolving {}/{}", update.done, update.total),
            AnalysisPhase::Writing => "writing".to_owned(),
        };
        let finished = update.total > 0 && update.done == update.total;
        self.show(&counts, update.current_path.as_deref(), finished);
    }
}

impl archivist_core::ProviderSink for StderrProgress {
    fn progress(&self, update: archivist_core::ProviderProgress) {
        let counts = match update.phase {
            archivist_core::ProviderPhase::Asking => {
                format!(
                    "asking {} {}/{}",
                    update.provider, update.done, update.total
                )
            }
            archivist_core::ProviderPhase::Analyzing => {
                format!("analyzing {}/{}", update.done, update.total)
            }
            archivist_core::ProviderPhase::Covers => {
                format!(
                    "covers from {} {}/{}",
                    update.provider, update.done, update.total
                )
            }
        };
        let finished = update.total > 0 && update.done == update.total;
        self.show(&counts, update.current_path.as_deref(), finished);
    }
}

impl ThumbSink for StderrProgress {
    fn progress(&self, update: ThumbProgress) {
        let counts = format!("rendering {}/{}", update.done, update.total);
        self.show(&counts, None, update.done == update.total);
    }
}

impl FilingSink for StderrProgress {
    fn progress(&self, update: FilingProgress) {
        let counts = format!("moving    {}/{}", update.done, update.total);
        let finished = update.done == update.total;
        self.show(&counts, update.current_path.as_deref(), finished);
    }
}

/// The last `PROGRESS_PATH_CHARS` characters of `path`.
fn tail(path: &str) -> String {
    let count = path.chars().count();
    if count <= PROGRESS_PATH_CHARS {
        return path.to_owned();
    }
    let skip = count - PROGRESS_PATH_CHARS + 1;
    format!("…{}", path.chars().skip(skip).collect::<String>())
}

/// `1536` → `1.5 KiB`.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn print_scan_report(report: &ScanReport, elapsed: Duration) {
    let status = if report.cancelled {
        "cancelled"
    } else {
        "done"
    };
    println!("Scan {status} in {:.2?}", elapsed);
    println!("  added      {}", report.added);
    println!("  renamed    {}", report.renamed);
    println!("  changed    {}", report.changed);
    println!("  duplicates {}", report.duplicates);
    println!("  missing    {}", report.removed);
    println!("  pending    {}", report.pending);
    if report.online_only > 0 {
        println!(
            "  online     {} (online-only cloud files never read; make them available offline              to include them)",
            report.online_only
        );
    }
    if report.hydrated > 0 {
        println!(
            "  downloaded {} (online-only files read for the first time)",
            report.hydrated
        );
    }
    println!("  unchanged  {}", report.unchanged);
    println!("  hashed     {}", report.hashed);
    if report.excluded > 0 {
        println!(
            "  excluded   {} (no longer matched by [scan] rules)",
            report.excluded
        );
    }
    if report.skipped_empty > 0 {
        println!(
            "  empty      {} (zero-length files, skipped)",
            report.skipped_empty
        );
    }
    if !report.unavailable_folders.is_empty() {
        println!(
            "  away       {} (not connected; their files were left as they were)",
            report.unavailable_folders.join(", ")
        );
    }
    if !report.parked.is_empty() {
        println!(
            "  parked     {} (left at a temporary name by an interrupted Organize; \
             resume or roll it back)",
            report.parked.len()
        );
        for path in &report.parked {
            println!("    {path}");
        }
    }
    if report.suspicious_vanish {
        println!(
            "  {} known files were not found, which usually means a drive is not mounted; \
             none was marked missing",
            report.vanished
        );
    }
    if !report.errors.is_empty() {
        println!("  errors     {}", report.errors.len());
        for (path, message) in &report.errors {
            println!("    {path}: {message}");
        }
    }
}

pub fn print_items(items: &[ItemSummary]) {
    for item in items {
        let uid = item.uid.get(..8).unwrap_or(&item.uid);
        // A folder of images says how many it holds.
        let images = match item.images {
            0 => String::new(),
            n => format!("  ({n} images)"),
        };
        println!("{uid}  {:<8}  {}{images}", item.status, item.title);
    }
}

pub fn print_duplicates(groups: &[DuplicateGroup]) {
    if groups.is_empty() {
        println!("No duplicates.");
        return;
    }
    let mut wasted = 0;
    for group in groups {
        let title = group.item_title.as_deref().unwrap_or("(no item)");
        println!(
            "{}  {}  {}",
            group.hash.short(12),
            human_bytes(group.size),
            title
        );
        for path in &group.paths {
            println!("    {path}");
        }
        wasted += group.size * (group.paths.len() as u64).saturating_sub(1);
    }
    println!(
        "{} duplicated files, {} reclaimable",
        groups.len(),
        human_bytes(wasted)
    );
}

pub fn print_stats(stats: &Stats) {
    println!(
        "Items:      {} ({} in inbox)",
        stats.items, stats.items_inbox
    );
    println!("Blobs:      {}", stats.blobs);
    println!(
        "Locations:  {} present, {} pending, {} missing",
        stats.locations_present, stats.locations_pending, stats.locations_missing
    );
    println!(
        "Size:       {} on disk, {} unique",
        human_bytes(stats.total_bytes),
        human_bytes(stats.unique_bytes)
    );
    println!("Duplicates: {}", stats.duplicate_groups);
}

pub fn print_analyze_report(report: &AnalyzeReport, elapsed: Duration) {
    let status = if report.cancelled {
        "cancelled"
    } else {
        "done"
    };
    println!("Analysis {status} in {:.2?}", elapsed);
    println!(
        "  metadata read   {} files ({} paths updated)",
        report.extract.content, report.extract.paths
    );
    println!("  items joined    {}", report.joined);
    println!("  items analyzed  {}", report.items);
    println!("  matched         {} (sure, accepted)", report.matched);
    println!(
        "  suggestions     {} ({} confident, ≥ {HIGH_CONFIDENCE})",
        report.suggestions, report.confident
    );
    println!(
        "  nodes           {} proposed, {} pruned",
        report.nodes_created, report.nodes_pruned
    );
    let unreadable = report.extract.errors.len() - report.extract.changed;
    if unreadable > 0 {
        println!("  unreadable      {unreadable} files (no embedded metadata used)");
    }
    if report.extract.changed > 0 {
        println!(
            "  changed         {} files since the last scan (not read; scan again)",
            report.extract.changed
        );
    }
    if report.unsettled {
        println!("  not settled     analyzing again may still change suggestions");
    }
    if report.confident > 0 {
        println!(
            "Review with `archivist suggestions`, accept with `archivist accept --all-above {HIGH_CONFIDENCE}`."
        );
    }
}

pub fn print_tree(nodes: &[TreeNode], ids: bool) {
    if nodes.is_empty() {
        println!("(empty ontology; run `archivist analyze`)");
    }
    fn walk(node: &TreeNode, depth: usize, ids: bool) {
        let mark = if node.status == "proposed" { "?" } else { " " };
        let id = if ids {
            format!(" [{}]", node.id)
        } else {
            String::new()
        };
        let counts = match (node.items, node.suggested) {
            (0, 0) => String::new(),
            (items, 0) => format!(" ({items})"),
            (0, suggested) => format!(" (+{suggested} suggested)"),
            (items, suggested) => format!(" ({items}, +{suggested} suggested)"),
        };
        println!(
            "{mark} {}{}{id}{counts}  ·{}",
            "  ".repeat(depth),
            node.name,
            node.type_id
        );
        for child in &node.children {
            walk(child, depth + 1, ids);
        }
    }
    for node in nodes {
        walk(node, 0, ids);
    }
}

pub fn print_suggestions(suggestions: &[Suggestion]) {
    if suggestions.is_empty() {
        println!("No pending suggestions.");
        return;
    }
    for s in suggestions {
        let uid = s.uid.get(..8).unwrap_or(&s.uid);
        let path = if s.path.is_empty() {
            "(unknown)".to_owned()
        } else {
            s.path
                .iter()
                .map(|n| n.name.as_str())
                .collect::<Vec<_>>()
                .join(" › ")
        };
        let title = s
            .fields
            .get("title")
            .and_then(|t| t.as_str())
            .unwrap_or(&s.title);
        println!("{uid}  {:.2}  {path} › {title}", s.confidence);
    }
}

/// Before → after, grouped by target folder.
pub fn print_plan(plan: &Plan) {
    let mut folder = None;
    for mv in &plan.moves {
        let (dir, name) = match mv.to.rsplit_once('/') {
            Some((dir, name)) => (dir, name),
            None => ("", mv.to.as_str()),
        };
        if folder != Some(dir) {
            let new = if plan.new_folders.iter().any(|f| f == dir) {
                "  (new)"
            } else {
                ""
            };
            println!("{}/{new}", if dir.is_empty() { "." } else { dir });
            folder = Some(dir);
        }
        println!("  {name}  ← {}", mv.from);
    }
    if !plan.collisions.is_empty() {
        println!("Blocked ({}):", plan.collisions.len());
        for c in &plan.collisions {
            println!("  {}: {} ({} items)", c.to, c.reason, c.items.len());
        }
    }
    if !plan.duplicates.is_empty() {
        // One content belongs to one item (design §4): extra copies stay where they are.
        println!("Duplicates left in place: {}", plan.duplicates.len());
        for d in &plan.duplicates {
            let kept = plan
                .moves
                .iter()
                .find(|m| m.hash == d.hash)
                .map(|m| m.to.as_str())
                .or_else(|| {
                    plan.unchanged
                        .iter()
                        .find(|u| u.hash == d.hash)
                        .map(|u| u.path.as_str())
                });
            match kept {
                Some(kept) => println!("  {}  (same content as {kept})", d.path),
                None => println!("  {}", d.path),
            }
        }
    }
    if !plan.skipped.is_empty() {
        println!("Skipped: {}", plan.skipped.len());
        for s in &plan.skipped {
            println!(
                "  {}: {}",
                s.path.as_deref().unwrap_or(&s.item_uid),
                s.reason
            );
        }
    }
    let fallback = plan.items.iter().filter(|i| i.fallback).count();
    if fallback > 0 {
        println!("{fallback} items lack levels and go to the fallback folder.");
    }
    println!(
        "{} ({} already in place, plan {})",
        plan.summary(),
        plan.unchanged.len(),
        plan.id
    );
}

pub fn print_filing_report(verb: &str, report: &FilingReport) {
    let moved = if report.restored > 0 {
        format!("moved back {} files", report.restored)
    } else {
        format!("moved {} files", report.moved)
    };
    println!(
        "{verb} plan {}: {moved}, {} items filed, {} items restored, {} folders removed",
        report.journal_id,
        report.items_filed,
        report.items_restored,
        report.folders_removed.len()
    );
    if report.cancelled {
        println!("Cancelled; run `archivist resume` to finish.");
    }
    for (path, message) in &report.failed {
        println!("  failed {path}: {message}");
    }
}

pub fn print_history(history: &[HistoryEntry]) {
    if history.is_empty() {
        println!("No plans applied yet.");
    }
    for entry in history {
        let state = match entry.state {
            archivist_core::JournalState::Applying => "interrupted",
            archivist_core::JournalState::Undoing => "undo interrupted",
            archivist_core::JournalState::Complete => "applied",
            archivist_core::JournalState::Undone => "undone",
        };
        println!("{}  {:<16}  {}", entry.id, state, entry.summary);
    }
}

pub fn print_providers(list: &[archivist_core::ProviderInfo], auto: bool) {
    if list.is_empty() {
        println!("No tag providers in library.toml ([providers.<id>]).");
        return;
    }
    for p in list {
        let status = if p.error.is_some() {
            "invalid"
        } else if p.approved {
            "approved"
        } else if p.changed {
            "changed since approval"
        } else {
            "not approved"
        };
        let enabled = if p.enabled { "enabled" } else { "not enabled" };
        println!(
            "{} ({}, {enabled}, {status} on this computer)",
            p.id, p.kind
        );
        if let Some(error) = &p.error {
            println!("  error: {error}");
        } else {
            println!("  {}", p.summary);
        }
        if p.credential_required {
            let what = match p.credential {
                archivist_core::providers::Credential::Login => "login",
                _ => "API key",
            };
            let saved = match (&p.account, p.has_key) {
                (Some(user), true) => format!("saved ({user})"),
                (None, true) => "saved".to_owned(),
                _ => format!(
                    "none: `archivist providers set-{} {}`",
                    if what == "login" { "login" } else { "key" },
                    p.id
                ),
            };
            println!("  {what}: {saved}");
        } else if p.origin.is_some() && p.kind == "llm" {
            println!(
                "  API key: {}",
                if p.has_key {
                    "saved"
                } else {
                    "none (fine for local servers)"
                }
            );
        }
        println!(
            "  config: {}",
            p.config_hash.get(..19).unwrap_or(&p.config_hash)
        );
    }
    if list
        .iter()
        .any(|p| p.enabled && !p.approved && p.error.is_none())
    {
        println!("Approve one with `archivist providers approve <id>`.");
    }
    if auto {
        println!(
            "Approved providers run after each scan on this computer (`archivist providers auto off` stops it)."
        );
    }
}

pub fn print_provider_report(report: &archivist_core::ProviderReport) {
    let status = if report.cancelled {
        "cancelled"
    } else {
        "done"
    };
    println!(
        "Tag providers {status}: answers for {} of {} items",
        report.answered, report.items
    );
    for p in &report.providers {
        let covers = if p.covers > 0 {
            format!(", {} covers", p.covers)
        } else {
            String::new()
        };
        println!(
            "  {:<12} {} asked, {} cached, {} failed, {} tags{covers}",
            p.id, p.asked, p.cached, p.failed, p.tags
        );
    }
    for id in &report.not_approved {
        println!("  {id:<12} not approved on this computer (skipped)");
    }
    for (id, error) in &report.invalid {
        println!("  {id:<12} invalid: {error}");
    }
    for (id, reason) in &report.missing_credential {
        println!("  {id:<12} {reason} (skipped)");
    }
    for failure in &report.failures {
        println!(
            "  failed {} ({}): {}",
            failure.path, failure.provider, failure.message
        );
    }
    if let Some(analysis) = &report.analysis {
        println!(
            "Re-analyzed: {} matched, {} suggestions ({} confident). Review with `archivist suggestions`.",
            analysis.matched, analysis.suggestions, analysis.confident
        );
    }
}

/// An item's cover (`archivist cover`).
pub fn print_cover(uid: &str, status: Option<&archivist_core::CoverStatus>) {
    use archivist_core::{CoverChoice, CoverKind};
    let Some(status) = status else {
        println!("{uid} has no file on this computer, so no cover.");
        return;
    };
    let shown = match status.shown {
        Some(CoverKind::File) => "the file's own cover",
        Some(CoverKind::Online) => "the online cover",
        None => "a generated cover",
    };
    let choice = match status.choice {
        CoverChoice::Auto => "automatic: the file's own, else the online one",
        CoverChoice::File => "the file's cover",
        CoverChoice::Online => "the online cover",
    };
    let yes = |b: bool| if b { "yes" } else { "no" };
    println!("{uid} shows {shown} (chosen: {choice}).");
    println!(
        "  own cover: {}, online cover: {}",
        yes(status.file),
        yes(status.online)
    );
    if !status.online && !status.file {
        println!(
            "  Books with an ISBN get an online cover from Open Library during `archivist providers run`."
        );
    }
}

/// Recently opened libraries, newest first.
pub fn print_recent(list: &[archivist_core::RecentLibrary]) {
    for r in list {
        let date = r.opened_at.get(..10).unwrap_or(&r.opened_at);
        let note = if r.available { "" } else { "  (not reachable)" };
        println!(
            "{date}  {:<24}  {:<8}  {}{note}",
            r.name,
            r.kind,
            r.root.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_are_humanized() {
        assert_eq!(human_bytes(12), "12 B");
        assert_eq!(human_bytes(1536), "1.5 KiB");
        assert_eq!(human_bytes(5 * 1024 * 1024), "5.0 MiB");
    }

    #[test]
    fn long_paths_keep_their_tail() {
        let long = "a/".repeat(50) + "file.pdf";
        let shown = tail(&long);
        assert_eq!(shown.chars().count(), PROGRESS_PATH_CHARS);
        assert!(shown.ends_with("file.pdf"));
    }
}
