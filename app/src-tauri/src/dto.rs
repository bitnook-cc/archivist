//! Wire types returned to the webview. Field lists mirror `app/src/api/types.ts`
//! (the source of truth); see `app/src/api/COMMANDS.md`.

use archivist_core::Library;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryInfo {
    pub root: PathBuf,
    pub name: String,
    pub kind: String,
    pub levels: Vec<String>,
    pub template: String,
}

impl From<&Library> for LibraryInfo {
    fn from(library: &Library) -> Self {
        let config = library.config();
        LibraryInfo {
            root: library.root().to_owned(),
            name: config.name.clone(),
            kind: config.kind.clone(),
            levels: config.schema.levels.clone(),
            template: config.schema.template.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetInfo {
    pub id: String,
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryStats {
    pub all: u64,
    pub review: u64,
    pub unsorted: u64,
    pub duplicates: u64,
    pub missing: u64,
    pub to_organize: u64,
}

/// Payload of the `scan://progress` event.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    /// walking | hashing | analyzing | done | cancelled | error
    pub phase: &'static str,
    pub done: u64,
    pub total: u64,
    pub current_path: Option<String>,
    pub new_items: u64,
    pub needs_review: u64,
    /// Finer stage inside a phase (`extracting` | `grouping` | `resolving` | `writing`
    /// during "analyzing"), for friendlier progress text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ScanProgress {
    pub fn phase(phase: &'static str) -> Self {
        ScanProgress {
            phase,
            done: 0,
            total: 0,
            current_path: None,
            new_items: 0,
            needs_review: 0,
            step: None,
            error: None,
        }
    }
}

/// `items_query` argument. All fields optional.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ItemQuery {
    pub list: Option<String>,
    pub node_id: Option<i64>,
    pub search: Option<String>,
    pub sort: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeRef {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemSummary {
    pub uid: String,
    pub title: String,
    pub status: String,
    pub path: Vec<NodeRef>,
    pub fields: BTreeMap<String, String>,
    pub thumb: Option<String>,
    pub file_count: u64,
    pub size: u64,
    pub duplicate: bool,
    pub missing: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub hash: String,
    pub path: String,
    pub size: u64,
    pub role: String,
    pub preferred: bool,
    pub media_type: String,
    pub state: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Signal {
    pub source: String,
    pub key: String,
    pub value: String,
    pub confidence: f64,
    /// The clue in plain language ("Found “Marvel” in the folder name").
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    #[serde(flatten)]
    pub summary: ItemSummary,
    pub files: Vec<FileEntry>,
    pub signals: Vec<Signal>,
    pub tags: Vec<NodeRef>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemPage {
    pub items: Vec<ItemSummary>,
    pub total: u64,
    pub next_cursor: Option<String>,
}

/// Mirrors `library.toml` (minus secrets). Providers are passed through untouched until
/// provider support lands (M7).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySettings {
    pub name: String,
    pub kind: String,
    pub levels: Vec<String>,
    pub template: String,
    pub fallback: String,
    pub filing_mode: String,
    pub ignore: Vec<String>,
    #[serde(default)]
    pub providers: Vec<serde_json::Value>,
}

/// `library_stats` result: the item-list counts plus review progress.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsOut {
    #[serde(flatten)]
    pub base: LibraryStats,
    /// Items placed in the hierarchy (accepted or assigned) but not yet filed on disk.
    pub accepted: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeType {
    pub id: String,
    pub label: String,
    pub hierarchical: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OntologyNode {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub parent_id: Option<i64>,
    /// Items placed at or below this node.
    pub count: u64,
    /// Items with a pending suggestion at or below this node.
    pub pending: u64,
    pub status: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OntologyTree {
    pub types: Vec<NodeType>,
    pub nodes: Vec<OntologyNode>,
}

/// One step of a suggested breadcrumb.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestedNode {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    /// A proposed node: it is created (confirmed) when the suggestion is accepted.
    pub is_new: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemProposal {
    /// The item's catalog id (one suggestion per item).
    pub id: i64,
    pub item: ItemSummary,
    pub suggestion: Vec<SuggestedNode>,
    pub confidence: f64,
    pub signals: Vec<Signal>,
    pub file_name: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeProposal {
    pub node: OntologyNode,
    pub parent_path: Vec<NodeRef>,
    pub item_count: u64,
    pub examples: Vec<String>,
    pub similar: Vec<NodeRef>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Proposals {
    pub items: Vec<ItemProposal>,
    pub nodes: Vec<NodeProposal>,
}

// ---- Stubs for M3 (shapes only; always empty for now) ----------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanPreview {
    pub id: String,
    pub moves: Vec<serde_json::Value>,
    pub collisions: Vec<serde_json::Value>,
    pub new_folders: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: String,
    pub applied_at: String,
    pub moves: u64,
    pub folders: u64,
    pub status: String,
    pub summary: String,
}
