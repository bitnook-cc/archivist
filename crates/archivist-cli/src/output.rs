//! Human-readable output for the CLI.

use archivist_core::{
    catalog::{DuplicateGroup, ItemSummary, Stats},
    AnalysisPhase, AnalysisProgress, AnalysisSink, AnalyzeReport, ProgressSink, ScanPhase,
    ScanProgress, ScanReport, Suggestion, TreeNode, HIGH_CONFIDENCE,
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
    fn show(&self, counts: &str, path: Option<&str>, finished_phase: bool) {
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
    println!("  unchanged  {}", report.unchanged);
    println!("  hashed     {}", report.hashed);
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
        println!("{uid}  {:<8}  {}", item.status, item.title);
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
    println!(
        "  suggestions     {} ({} confident, ≥ {HIGH_CONFIDENCE})",
        report.suggestions, report.confident
    );
    println!(
        "  nodes           {} proposed, {} pruned",
        report.nodes_created, report.nodes_pruned
    );
    if !report.extract.errors.is_empty() {
        println!(
            "  unreadable      {} files (no embedded metadata used)",
            report.extract.errors.len()
        );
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
