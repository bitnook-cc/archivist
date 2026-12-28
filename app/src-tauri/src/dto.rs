//! Wire types returned to the webview. Field lists mirror `app/src/api/types.ts`
//! (the source of truth); see `app/src/api/COMMANDS.md`.

use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryInfo {
    pub root: PathBuf,
    pub name: String,
    pub kind: String,
    /// Folder levels, outermost first, tag groups used as levels included.
    pub levels: Vec<String>,
    /// The levels that are tag groups (facets) rather than places.
    pub tag_levels: Vec<String>,
    pub template: String,
    /// Files are moved into folders by Organize (`[filing] mode = "move"`); else they stay
    /// where they are and the folders exist only here.
    pub organize: bool,
    /// The kinds of item this library holds (`[types] list`), and those left out of its
    /// lists unless shown.
    pub types: Vec<String>,
    pub hidden_types: Vec<String>,
    /// File extensions the scan looks for (empty: every file).
    pub extensions: Vec<String>,
    /// What the user should know about this library (location, conflict copies, a
    /// taken-over or uncleanly closed session), found when it was opened.
    pub warnings: Vec<archivist_core::LibraryWarning>,
    /// This opening of the library (S13): changes name it and are refused once another
    /// library (or this one again) was opened; events carry it.
    pub session: u64,
}

/// A catalog snapshot (`.archivist/backups/`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupRef {
    pub id: String,
    /// ISO 8601 (UTC).
    pub created_at: String,
    pub size: u64,
}

/// `library_open` / `library_restore_backup` result: opened, or a problem the user can
/// resolve (D2: open on another computer; D3: the catalog is damaged).
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
#[allow(clippy::large_enum_variant)] // sent to the webview once, never kept
pub enum OpenOutcome {
    Opened {
        info: LibraryInfo,
    },
    /// Another computer has the library open (fresh stamp). Retry with `force`.
    #[serde(rename_all = "camelCase")]
    OpenElsewhere {
        host: String,
        /// ISO 8601: that computer's last sign of life.
        since: String,
    },
    /// The catalog can't be used: damaged, or it belongs to another library.
    #[serde(rename_all = "camelCase")]
    CatalogDamaged {
        /// The catalog belongs to another library (rather than being damaged).
        wrong_library: bool,
        /// The catalog is not there at all (deleted, or not synced yet; review C24).
        missing: bool,
        /// The newest snapshot, if there is one.
        backup: Option<BackupRef>,
    },
    /// `backup_restore` only: the library was closed and couldn't be opened again.
    Closed {
        message: String,
    },
}

/// `library_delete` result. With `error`, the library was closed but not deleted.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryDeleted {
    pub name: String,
    pub root: String,
    /// Bytes of the search index deleted on this computer.
    pub index_bytes: u64,
    /// Bytes of `.archivist` freed.
    pub meta_bytes: u64,
    /// What could not be removed (a program held a file): no longer a library.
    pub leftover: Option<String>,
    pub error: Option<String>,
}

/// `backup_restore` result: where the library is now, and why the restore failed (if it did).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupRestored {
    pub outcome: OpenOutcome,
    pub error: Option<String>,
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
    /// Placed by themselves, because the match was sure.
    pub matched: u64,
    pub missing: u64,
    /// Items with a PDF or EPUB: "Inside files" can search them.
    pub searchable: u64,
    pub to_organize: u64,
}

/// Payload of the `scan://progress` event.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    /// walking | hashing | analyzing | done | cancelled | error
    pub phase: &'static str,
    /// The library opening the scan belongs to (`LibraryInfo::session`).
    pub session: u64,
    /// The app started it by itself, because files changed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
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
    /// On `done`: files that could not be read (they are skipped, not lost).
    #[serde(skip_serializing_if = "is_zero")]
    pub unreadable: u64,
    /// On `done`: the first few of those paths.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unreadable_paths: Vec<String>,
    /// On `done`: files whose details (embedded metadata) could not be read.
    #[serde(skip_serializing_if = "is_zero")]
    pub details_unreadable: u64,
    /// On `done`: the first few of those paths, each with what went wrong.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub details_unreadable_paths: Vec<UnreadableFile>,
    /// On `done`: files that changed while they were being looked at (not read; scan
    /// again to include them).
    #[serde(skip_serializing_if = "is_zero")]
    pub changed_since_scan: u64,
    /// On `done`: known files not found by this scan.
    #[serde(skip_serializing_if = "is_zero")]
    pub vanished: u64,
    /// On `done`: most of the library vanished at once (a drive or share is probably
    /// not connected), so nothing was marked missing. `scan_confirm_missing` marks them.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub suspicious_vanish: bool,
    /// On `done`: known files the current skip rules now leave out (dropped from the
    /// catalog, not missing).
    #[serde(skip_serializing_if = "is_zero")]
    pub excluded: u64,
    /// On `done`: empty (zero-length) files that were left out.
    #[serde(skip_serializing_if = "is_zero")]
    pub skipped_empty: u64,
    /// On `done`: additional folders of the library that are not there now (their names);
    /// their files were left as they were.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unavailable_folders: Vec<String>,
    /// On `done`: files an interrupted organize left under a temporary name (library
    /// paths). Finishing or putting back that organize moves them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parked: Vec<String>,
    /// On `done`: online-only cloud files that were never read (they show as greyed
    /// placeholder items until they are available offline).
    #[serde(skip_serializing_if = "is_zero")]
    pub online_only: u64,
    /// On `done`: the first 50 of those paths.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub online_only_paths: Vec<String>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl ScanProgress {
    pub fn phase(phase: &'static str) -> Self {
        ScanProgress {
            phase,
            session: 0,
            auto: false,
            done: 0,
            total: 0,
            current_path: None,
            new_items: 0,
            needs_review: 0,
            step: None,
            error: None,
            unreadable: 0,
            unreadable_paths: Vec::new(),
            details_unreadable: 0,
            details_unreadable_paths: Vec::new(),
            changed_since_scan: 0,
            vanished: 0,
            suspicious_vanish: false,
            excluded: 0,
            skipped_empty: 0,
            unavailable_folders: Vec::new(),
            parked: Vec::new(),
            online_only: 0,
            online_only_paths: Vec::new(),
        }
    }
}

/// `items_query` argument. All fields optional.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ItemQuery {
    pub list: Option<String>,
    /// A place in the sidebar tree: items with every one of these values.
    pub place: Vec<i64>,
    pub search: Option<String>,
    /// Tag filters: `t:<node id>`, `d:<decade>`, `f:<file type>` or `s:<reading status>` (values of one group ORed, groups
    /// ANDed).
    pub tags: Vec<String>,
    /// Item types left out (the library's hidden types, unless the user shows them).
    #[serde(default)]
    pub hide_types: Vec<String>,
    /// Only items with a file under this folder of the library (`D&D/5e`).
    pub folder: Option<String>,
    /// The videos of one show (`ShowInfo::key`), sorted as episodes unless `sort` says otherwise.
    #[serde(default)]
    pub show: Option<String>,
    /// The other way round.
    #[serde(default)]
    pub reverse: bool,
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
    /// Catalog id (not sent; used to look up the cover).
    #[serde(skip)]
    pub id: i64,
    pub uid: String,
    pub title: String,
    pub status: String,
    pub path: Vec<NodeRef>,
    pub fields: BTreeMap<String, String>,
    /// What is known about it for lists: `fields` over suggested ones over what its files
    /// and their names say (`year`, `author`, `quality`, `show`, `season`, `code`, …).
    pub facts: BTreeMap<String, String>,
    /// Folder of its main file, relative to the library (`""`: the library folder).
    pub folder: String,
    /// When it was first seen, ISO 8601 (UTC).
    pub added: String,
    /// Absolute path of the small (256 px) cover thumbnail, once generated; the
    /// webview turns it into an asset URL. `None`: a generated cover is shown.
    pub thumb: Option<String>,
    /// The large (512 px) thumbnail, for the inspector and quick preview.
    pub thumb_large: Option<String>,
    pub file_count: u64,
    pub size: u64,
    pub duplicate: bool,
    pub missing: bool,
    /// Nothing of it is on this computer: online-only cloud files (never read, or made
    /// online-only by the cloud app). Organize leaves it where it is.
    pub online_only: bool,
    /// `unmarked` | `reading` | `read`.
    pub reading: String,
    /// How far it was read here (0..1), if it was opened in the reader.
    pub progress: Option<f64>,
    /// The reader it opens in (`comic`, `image`, `pdf`, `epub`), if any.
    pub read_kind: Option<String>,
    /// File types of its main and alternative-format files, preferred first
    /// (`[{format: "CBZ", namedAs: "cbr"}, {format: "PDF", namedAs: null}]`).
    pub formats: Vec<archivist_core::format::FileFormat>,
}

/// `reader_open`: a book open in the reader.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReaderBook {
    /// Names the book in page URLs (`archivist-page://localhost/<token>/<n>`).
    pub token: String,
    pub uid: String,
    /// `comic` | `image` | `pdf` | `epub`.
    pub kind: String,
    pub title: String,
    /// Page count (0 for an EPUB, which paginates itself).
    pub pages: u64,
    /// PDF page sizes in points, `[width, height]`.
    pub sizes: Vec<[f32; 2]>,
    /// Where the reader left off: a page index as text, or an EPUB CFI.
    pub position: Option<String>,
    /// The reading status now (`reading` after opening an unmarked item).
    pub reading: String,
    /// Read right to left (remembered for the series).
    pub rtl: bool,
    /// The file being read, library-relative (for "Open in your app").
    pub path: String,
    /// Opened from a search hit or a citation (`reader_open_content`): looking something
    /// up is not reading, so neither the reading status nor the saved position changes
    /// (indexing design §6.4); `reader_progress` leaves them alone.
    pub lookup: bool,
}

/// `reader_open_content`: where to open a file of a content hash. A physical page index
/// (PDF, comic) or an EPUB spine item and character offset into that spine document's
/// text content (indexing design §6.3).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentAt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spine: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
}

/// `reader_open_content`: the book, opened at `at`, or the online-only item to offer to
/// download.
#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "state",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ReaderContent {
    Open {
        book: Box<ReaderBook>,
        /// Where to show it (a page clamped to the book's pages).
        at: ContentAt,
        /// The content was replaced: this is the newest version that is here.
        newer_version: bool,
    },
    OnlineOnly {
        uid: String,
        title: String,
    },
}

/// `search_inside`: what to search for and where (the library browser's view and tag
/// filters, a reading status, or one item for "more in this book").
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InsideQuery {
    pub text: String,
    pub list: Option<String>,
    /// As [`ItemQuery::place`].
    pub place: Vec<i64>,
    /// `t:<node id>`, `d:<decade>` or `f:<file type>`, as in [`ItemQuery::tags`].
    pub tags: Vec<String>,
    /// Only items with a file under this folder, as in [`ItemQuery::folder`].
    #[serde(default)]
    pub folder: Option<String>,
    /// `unmarked`, `reading` or `read`.
    pub reading: Option<String>,
    /// Only this item: "more in this book".
    pub item_uid: Option<String>,
    /// Books to return (default 50) and pages per book (default 3).
    pub books: Option<usize>,
    pub pages_per_book: Option<usize>,
}

/// `search_inside`: search inside files is off on this computer, or what was found.
#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "state",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum InsideResults {
    /// Turned off for this library on this computer (Settings turns it on).
    Off,
    Results {
        /// The query as understood (with corrections applied).
        query: String,
        books: Vec<InsideBook>,
        more_books: bool,
        /// Misspelled words searched as close spellings instead.
        corrections: Vec<InsideCorrection>,
        /// Files the filters allowed.
        searched: usize,
        /// Still reading the text of some files: the results are partial.
        indexing: Option<InsideIndexing>,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InsideCorrection {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InsideIndexing {
    /// Files with text so far, of those that will have it.
    pub indexed: u64,
    pub eligible: u64,
}

/// One book (item) with its best matching pages.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InsideBook {
    pub item_uid: String,
    pub title: String,
    /// Place in the hierarchy, outermost first.
    pub place: Vec<String>,
    /// Every page shown is in a file that is online-only.
    pub online_only: bool,
    pub matched_pages: usize,
    /// More pages matched than are shown: "more in this book".
    pub more_pages: bool,
    pub pages: Vec<InsidePage>,
}

/// A page reference that stays valid: the full content hash and the physical page.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InsideCitation {
    pub hash: String,
    /// 0-based physical page index (PDF); `None` for an EPUB or text section.
    pub page: Option<u32>,
    /// Printed page label ("195"), when the PDF has one.
    pub label: Option<String>,
    /// Machine form `b3:<hash>#p=<page>`.
    pub cite: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InsidePage {
    pub citation: InsideCitation,
    /// Where `reader_open_content` opens it.
    pub at: ContentAt,
    /// Outline path ("Chapter 9: Combat › Grappling").
    pub heading: Option<String>,
    pub snippet: String,
    /// `[start, end)` character offsets of matched words in `snippet`.
    pub highlights: Vec<[usize; 2]>,
    /// Matched words on the page.
    pub matches: usize,
    /// A present file of this content (library-relative).
    pub path: Option<String>,
    /// "PDF", "EPUB".
    pub file_type: Option<String>,
    pub online_only: bool,
    /// Places this same content is at (duplicates show once).
    pub copies: u32,
}

/// The reading status after a change.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReaderState {
    pub reading: String,
}

/// `reader_progress`: where the reader is.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReaderPosition {
    pub position: String,
    pub page: Option<u32>,
    pub pages: Option<u32>,
    pub fraction: f64,
    #[serde(default)]
    pub finished: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    /// `b3:` + hex; empty for an online-only file that was never read.
    pub hash: String,
    pub path: String,
    pub size: u64,
    pub role: String,
    pub preferred: bool,
    pub media_type: String,
    pub state: String,
    /// What the file is (`PDF`, `CBZ`), from its content, else its extension.
    pub format: Option<String>,
    /// Its extension when that names another type (`cbr` for a ZIP named `.cbr`).
    pub named_as: Option<String>,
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
    /// Applied tags of the item's tag groups.
    pub tags: Vec<ItemTag>,
    /// Details (one value per item): the item's fields over the suggested ones.
    pub details: BTreeMap<String, String>,
    /// The product this item is a part of (a map of an adventure), and its own parts.
    /// Placed by itself because the match was sure, and not moved yet: "Not right" takes it
    /// back (filled in by `item_get`).
    pub matched: bool,
    pub part_of: Option<archivist_core::catalog::ItemLink>,
    pub parts: Vec<archivist_core::catalog::ItemLink>,
    /// Download / free up space for its files (filled in by `item_get`).
    pub cloud: ItemCloud,
    /// Its own cover and an online one (downloaded by a look-up for books without
    /// one), and which is shown; `None`: no file on this computer (filled in by
    /// `item_get`).
    pub cover: Option<archivist_core::CoverStatus>,
}

/// A tag on an item.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemTag {
    pub id: i64,
    pub facet: String,
    pub name: String,
    /// `comicinfo` | `opf` | `pdfinfo` | `filename` | `provider:<id>` | `user`.
    pub source: String,
}

/// A tag group.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Facet {
    pub id: String,
    pub label: String,
    pub values: u64,
    pub items: u64,
    pub folder_level: bool,
    pub derived: bool,
}

/// A value of a tag group.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagValue {
    pub id: i64,
    pub name: String,
    pub count: u64,
}

/// "Browse by": one tag group with value counts.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FacetCounts {
    pub id: String,
    pub label: String,
    pub total: usize,
    pub values: Vec<FacetValue>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FacetValue {
    /// `t:<tag id>`, `d:<decade>` or `f:<file type>`.
    pub key: String,
    pub name: String,
    pub count: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemPage {
    pub items: Vec<ItemSummary>,
    pub total: u64,
    pub next_cursor: Option<String>,
}

fn yes() -> bool {
    true
}

/// The editable part of `library.toml`. Tag providers are not part of it until M7
/// (decision D1: they need per-machine consent first).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySettings {
    pub name: String,
    pub kind: String,
    pub levels: Vec<String>,
    /// Levels that are tag groups; part of `levels`.
    #[serde(default)]
    pub tag_levels: Vec<String>,
    pub template: String,
    pub fallback: String,
    /// Item types, in order, and the hidden ones (`[types]`).
    pub types: Vec<String>,
    pub hidden_types: Vec<String>,
    pub filing_mode: String,
    pub ignore: Vec<String>,
    /// Scan by itself when files change while the library is open (`[scan] watch`).
    #[serde(default = "yes")]
    pub watch: bool,
    /// Folders left as they are (`[[organize.folder]]` with `scheme = "keep"`).
    #[serde(default)]
    pub kept_folders: Vec<String>,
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
    /// The tree row's place: its values from the root down, this node last. A value
    /// can sit under several parents (one "Annual" series under Marvel and DC), so a
    /// row is keyed by its path, not its id.
    pub path: Vec<i64>,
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
    /// The first level the suggestion has no place for (`publisher`), if any: the
    /// item needs that chosen before it can be accepted in bulk.
    pub missing: Option<String>,
    /// Complete and at or above the core's "sure" threshold: what "looks right" and
    /// what `proposal_accept_all` accepts (decided by the core, not by the app).
    pub confident: bool,
    pub signals: Vec<Signal>,
    pub file_name: String,
    /// Extracted values that matched nothing known: a correction may teach them as
    /// another name of the chosen place ("Always file … under …", review C6).
    pub teach: Vec<archivist_core::TeachCandidate>,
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
    /// Late files of decided items (review C9).
    pub attachments: Vec<AttachmentProposal>,
}

/// A file analysis added to a decided item (`state` `added`, with an undo) or offers
/// to an item grouped by hand (`offered`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentProposal {
    /// `b3:` + hex.
    pub hash: String,
    pub path: String,
    /// `added` | `offered`.
    pub state: String,
    /// `extra` | `alt-format`.
    pub role: String,
    pub item_uid: String,
    pub item_title: String,
    /// For an offered file: the item it belongs to meanwhile.
    pub file_item_uid: Option<String>,
}

// ---- Organize ---------------------------------------------------------------------

/// One file move in the preview.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanMove {
    pub item_uid: String,
    pub title: String,
    pub from: String,
    pub to: String,
    pub size: u64,
}

/// Moves into one destination folder.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanGroup {
    /// Relative folder (`""` = the library folder itself).
    pub folder: String,
    /// The folder does not exist yet.
    pub new: bool,
    pub moves: Vec<PlanMove>,
}

/// Files that cannot move because of a name clash; their items are left out.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanCollision {
    pub target: String,
    pub titles: Vec<String>,
    /// Plain words.
    pub reason: String,
}

/// A file that stays where it is (an extra copy, or something that can't be filed).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanLeft {
    pub item_uid: String,
    pub title: String,
    pub path: Option<String>,
    /// Plain words (empty for duplicates).
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanPreview {
    pub id: String,
    /// `move` | `catalog-only`
    pub mode: &'static str,
    /// Moves grouped by destination folder, sorted by folder.
    pub groups: Vec<PlanGroup>,
    pub move_count: u64,
    pub bytes: u64,
    pub new_folders: u64,
    /// Items applying would file (moved, or already in place and marked done).
    pub ready: u64,
    pub collisions: Vec<PlanCollision>,
    /// Extra copies of planned files; they stay where they are (one file belongs to
    /// one item).
    pub duplicates: Vec<PlanLeft>,
    /// Items left out: missing files, cloud files not downloaded, not enough details.
    pub skipped: Vec<PlanLeft>,
}

/// One applied plan (a filing journal).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: String,
    /// ISO 8601 (UTC).
    pub applied_at: String,
    /// Files moved (and still moved, unless undone).
    pub moves: u64,
    pub failed: u64,
    pub items: u64,
    /// `applied` | `partial` (some moves failed) | `undone` | `interrupted`
    pub status: &'static str,
    /// For `interrupted`: what was interrupted, `organize` or `undo`.
    pub interrupted: Option<&'static str>,
    pub catalog_only: bool,
    /// Plain words: "Moved 132 files into 14 folders".
    pub summary: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedMove {
    pub path: String,
    pub message: String,
}

/// What an apply, undo, resume or rollback did.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilingResult {
    pub entry: HistoryEntry,
    pub moved: u64,
    pub restored: u64,
    pub failed: Vec<FailedMove>,
    /// Stopped early: the run is `interrupted` and can be finished or put back.
    pub cancelled: bool,
}

/// Payload of the `plan://progress` event.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanProgress {
    /// The library opening the run belongs to (`LibraryInfo::session`).
    pub session: u64,
    pub plan_id: String,
    pub done: u64,
    pub total: u64,
    pub current: Option<String>,
    /// `applying` | `undoing` | `resuming` | `rolling-back` | `done` | `cancelled` | `error`
    pub phase: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One item whose cover thumbnail was just generated (`thumbs://ready`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThumbReady {
    pub uid: String,
    pub thumb: String,
    pub thumb_large: Option<String>,
}

/// Payload of `thumbs://ready`: a batch of items that have a cover now.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThumbsReady {
    pub items: Vec<ThumbReady>,
}

/// Payload of `thumbs://progress` (at most a few per second; `finished` on the last).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThumbsProgress {
    pub done: u64,
    pub total: u64,
    pub finished: bool,
}

// ---- Look-ups (tag providers, design §7) -------------------------------------------

/// One look-up defined in `library.toml` (`[providers.<id>]`), with this computer's
/// consent status, in plain words.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Lookup {
    pub id: String,
    /// `openlibrary` | `metron` | `comicvine` | `tmdb` | `llm` | `command` | `invalid`
    pub kind: String,
    /// In sentences: "Open Library", "Metron", "Your AI model", "Your script “tag”"
    pub name: String,
    /// The row's heading: "Comic details from Metron", "Book details from Open Library"
    /// (the name for everything else).
    pub title: String,
    /// `not-allowed` | `allowed` | `changed` | `problem`
    pub status: &'static str,
    /// Why it can't be used (status `problem`).
    pub problem: Option<String>,
    /// One sentence: what runs or where data goes, and what is sent.
    pub summary: String,
    /// What each request contains, one line each.
    pub sends: Vec<String>,
    /// Command look-ups: the command line that runs (in a temporary folder of its own).
    pub runs: Option<String>,
    /// Web look-ups: the address requests go to.
    pub address: Option<String>,
    /// Web look-ups: scheme, host and port.
    pub origin: Option<String>,
    /// Web look-ups with a key or login: the whole address (origin and path) it is saved
    /// for and only ever sent to. Pass it back when saving or removing a key.
    pub key_for: Option<String>,
    /// The address is on this computer (localhost, or a loopback IP address).
    pub local: bool,
    /// AI models: the model name.
    pub model: Option<String>,
    /// What it uses from the keychain: `none` | `api-key` | `login` (Metron; an API
    /// token works too).
    pub credential: &'static str,
    /// It runs only once that credential is saved (Metron, ComicVine, TMDB).
    pub credential_required: bool,
    /// Metron: the user name saved (never the password).
    pub account: Option<String>,
    /// A key or login for `origin` is saved in the system keychain (the secret itself is
    /// never sent to the webview).
    pub has_credential: bool,
    /// Listed in `[providers] enabled`.
    pub enabled: bool,
    /// Allowed on this computer, enabled, and its required credential is saved: it runs
    /// when asked.
    pub ready: bool,
    /// Pass back to `provider_allow` (refused when the definition changed meanwhile).
    pub config_hash: String,
}

/// `providers_list` result.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Lookups {
    pub lookups: Vec<Lookup>,
    /// Ask the allowed look-ups after each scan: the library asks for it (`[providers]
    /// auto`) and this computer turned it on.
    pub auto: bool,
    /// A look-up run is going on: changes are refused until it is done.
    pub busy: bool,
}

/// `provider_add` result.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LookupAdded {
    pub id: String,
    pub list: Lookups,
}

/// `provider_add` argument: the two common cases (command look-ups are added by
/// editing `library.toml`).
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum LookupDraft {
    #[serde(rename_all = "camelCase")]
    Llm {
        address: String,
        model: String,
        #[serde(default)]
        text_chars: usize,
    },
    Openlibrary,
    Metron,
    Comicvine,
    Tmdb,
}

/// A model an AI service offers (`provider_models`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiModel {
    pub id: String,
    /// Its plain name ("Claude Opus 5.6"), when the service gives one.
    pub name: Option<String>,
}

/// A look-up skipped by a run because its login or key isn't saved.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LookupSkipped {
    pub id: String,
    /// Its name ("Metron").
    pub lookup: String,
    /// `login` | `api-key`: what to add.
    pub credential: &'static str,
}

/// One file a look-up couldn't check.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LookupFailure {
    pub lookup: String,
    pub path: String,
    pub message: String,
}

/// What a look-up run did (on the terminal `providers://progress` event).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LookupResult {
    /// Items in scope.
    pub items: u64,
    /// Items a look-up had an answer for (now or from earlier runs).
    pub answered: u64,
    /// Items whose look-up answers changed (new suggestions).
    pub touched: u64,
    /// Files that couldn't be checked (all look-ups together).
    pub failed: u64,
    /// Answers reused from earlier runs.
    pub reused: u64,
    /// Requests made.
    pub asked: u64,
    /// Online covers downloaded (books without a cover of their own).
    pub covers: u64,
    /// Names of the look-ups that ran.
    pub asked_lookups: Vec<String>,
    /// Enabled look-ups that are not allowed on this computer (did not run).
    pub not_allowed: Vec<String>,
    /// Allowed look-ups that didn't run because their login or key isn't saved.
    pub missing_credential: Vec<LookupSkipped>,
    /// The first failures, for "details".
    pub failures: Vec<LookupFailure>,
}

/// Payload of the `providers://progress` event.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LookupProgress {
    /// asking | covers | analyzing | done | cancelled | error
    pub phase: &'static str,
    /// The look-up being asked (its name), while asking.
    pub lookup: Option<String>,
    pub done: u64,
    pub total: u64,
    pub current_path: Option<String>,
    /// Started by itself after a scan (`[providers] auto`).
    pub automatic: bool,
    /// On `done` (and `cancelled`): what happened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<LookupResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl LookupProgress {
    pub fn phase(phase: &'static str, automatic: bool) -> Self {
        LookupProgress {
            phase,
            lookup: None,
            done: 0,
            total: 0,
            current_path: None,
            automatic,
            result: None,
            error: None,
        }
    }
}

// ---- Cloud files (download / free up space) -------------------------------------

/// What a download or "free up space" request is about.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CloudScope {
    /// The files of these items.
    Items { uids: Vec<String> },
    /// Every online-only file of the library (the notice's "Download all").
    OnlineOnly,
}

/// `cloud_plan`: what a request would do, for its confirmation.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudPlan {
    pub action: archivist_core::cloud::CloudAction,
    /// Files it would download or free up.
    pub files: u64,
    /// Their total size.
    pub bytes: u64,
    /// Items they belong to.
    pub items: u64,
    /// Download: bytes free on the library's drive, if known.
    pub free_bytes: Option<u64>,
    /// Free up: titles of the items among them that are being read (started and not
    /// finished, or open in the reader), the first few.
    pub in_use: Vec<String>,
    pub in_use_count: u64,
    /// Files in a cloud folder that can't be done from here.
    pub unsupported: u64,
    /// Free up: some files are in a Dropbox or OneDrive folder on macOS, where only
    /// Finder can free up space ("Remove Download").
    pub use_finder: bool,
}

/// What Details offers for an item's files.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemCloud {
    /// Bytes to download, when some of its files are online-only and can be downloaded.
    pub download: Option<u64>,
    /// Bytes to free up, when its files are on this computer in a folder that supports it.
    pub free_up: Option<u64>,
    /// Its files are in a Dropbox or OneDrive folder on macOS: "Remove Download" in Finder.
    pub use_finder: bool,
}

/// The item being downloaded and how far.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudCurrent {
    pub uid: String,
    /// 0..1
    pub fraction: f64,
}

/// Payload of the `cloud://progress` event.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudProgress {
    /// The library opening the request belongs to (`LibraryInfo::session`).
    pub session: u64,
    pub action: archivist_core::cloud::CloudAction,
    /// running | done | cancelled | error
    pub phase: &'static str,
    pub files_total: u64,
    pub files_done: u64,
    pub bytes_total: u64,
    pub bytes_done: u64,
    /// Items whose files are not finished yet (each once).
    pub waiting: Vec<String>,
    /// Download: the item whose file is arriving.
    pub current: Option<CloudCurrent>,
    /// On the terminal event: files the system refused, and the first few paths.
    pub failed: u64,
    pub failed_paths: Vec<String>,
    /// On the terminal event: files the cloud app hasn't got to yet (it may still).
    pub not_finished: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A file whose details could not be read, and why (the extractor's message).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnreadableFile {
    pub path: String,
    pub reason: String,
}

/// `shows_list`: a show of a TV library, with its poster (or an episode's cover).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Show {
    #[serde(flatten)]
    pub info: archivist_core::catalog::shows::ShowInfo,
    pub thumb: Option<String>,
    /// Cover of the next episode, for "Next up".
    pub next_thumb: Option<String>,
}

/// A folder Organize left behind (`archivist_core::leftovers`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftoverFolder {
    /// Library-relative.
    pub path: String,
    /// The most doubtful of its files: `system` | `copy` | `clutter` | `other`; `null`
    /// without files.
    pub kind: Option<archivist_core::leftovers::LeftoverFile>,
    pub bytes: u64,
    pub files: Vec<LeftoverFile>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftoverFile {
    /// Below the folder.
    pub path: String,
    pub size: u64,
    pub kind: archivist_core::leftovers::LeftoverFile,
    /// Why it can't be thrown away here: `item` | `online` | `link`; `null`: it can.
    pub bound: Option<archivist_core::leftovers::Bound>,
    /// Of a `copy`: where an identical file stays.
    pub copy_of: Option<String>,
    /// Of a `clutter`: the same for the same content.
    pub same: Option<String>,
}

impl From<&archivist_core::leftovers::LeftoverFolder> for LeftoverFolder {
    fn from(f: &archivist_core::leftovers::LeftoverFolder) -> Self {
        LeftoverFolder {
            path: f.path.clone(),
            kind: f.kind(),
            bytes: f.bytes(),
            files: f
                .files
                .iter()
                .map(|x| LeftoverFile {
                    path: x.path.clone(),
                    size: x.size,
                    kind: x.kind,
                    bound: x.bound,
                    copy_of: x.copy_of.clone(),
                    same: x.hash.map(|h| h.to_hex()),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Leftovers {
    /// Folders that can be cleaned up.
    pub folders: Vec<LeftoverFolder>,
    /// Emptied folders that hold something else: they stay, but single files can go.
    pub kept: Vec<LeftoverFolder>,
}

/// `leftovers://progress`: before each folder or file.
#[derive(Debug, Clone, Serialize)]
pub struct LeftoversProgress {
    pub done: usize,
    pub total: usize,
}

/// What a clean-up did.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftoversReport {
    pub folders: u64,
    /// Files picked one by one.
    pub files: u64,
    pub bytes: u64,
    /// Stopped before the end.
    pub stopped: bool,
    /// Left as they were, and why.
    pub skipped: Vec<FailedMove>,
}

impl From<archivist_core::leftovers::LeftoverReport> for LeftoversReport {
    fn from(r: archivist_core::leftovers::LeftoverReport) -> Self {
        LeftoversReport {
            folders: r.folders as u64,
            files: r.files as u64,
            stopped: r.stopped,
            bytes: r.bytes,
            skipped: r
                .skipped
                .into_iter()
                .map(|(path, message)| FailedMove { path, message })
                .collect(),
        }
    }
}
