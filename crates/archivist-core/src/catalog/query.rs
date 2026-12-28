//! Read-side catalog queries for the CLI and the UI: item lists with keyset pagination
//! and per-row aggregates, item details, locations, duplicates and summary statistics.

use super::Catalog;
use crate::{
    hash::ContentHash,
    ontology::{PathNode, PathOf},
    review::Suggestion,
    Error, Result,
};
use rusqlite::{params, types::Value, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Largest page [`Catalog::items_query`] returns, whatever `limit` asks for.
pub const MAX_PAGE: usize = 1000;
/// Later versions [`Catalog::newer_versions`] follows at most.
pub const MAX_VERSIONS: usize = 64;

/// Which items to list. All criteria are combined with AND; `None` means "any".
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemFilter {
    /// Full-text search over title and paths; every word must match (as a prefix).
    pub text: Option<String>,
    /// Item status: `inbox`, `proposed`, `accepted` or `filed`.
    pub status: Option<String>,
    /// Items placed (or tagged) with every one of these values: a place in the tree
    /// (`[publisher, series]`), or one tag.
    pub place: Vec<i64>,
    /// Items with these tags (node ids): values of one facet are alternatives (OR),
    /// facets must all match (AND).
    pub tags: Vec<i64>,
    /// Items whose release year lies in one of these decades (`1990`).
    pub decades: Vec<i64>,
    /// Items with a file of one of these types (`PDF`, `CBZ`; see [`crate::format`]).
    pub formats: Vec<String>,
    /// Items with a file under this folder of the library (`D&D/5e`, see
    /// [`crate::bulk`]); `None` or `""` for all.
    pub folder: Option<String>,
    /// Items with one of these reading statuses ([`super::reading::STATUSES`]).
    pub reading: Vec<String>,
    /// The videos of one show ([`super::shows::ShowInfo::key`]).
    pub show: Option<String>,
    /// Leave out items of these item types (`[types] hidden`: Map, Token), by name.
    pub hide_types: Vec<String>,
    /// Smart list the items belong to.
    pub list: ItemList,
    /// Order of the results (and the shape of the cursor).
    pub sort: ItemSort,
    /// The other way round.
    pub reverse: bool,
}

/// Smart lists of the library browser.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemList {
    #[default]
    All,
    /// Needs review: status `inbox` or `proposed`.
    Inbox,
    /// Not placed in the hierarchy (no leaf node).
    Unsorted,
    /// Some content is present at more than one path.
    Duplicates,
    /// Placed by analysis itself ([`crate::review::AUTOMATIC`]).
    Matched,
    /// Some content vanished: only missing locations, no present or pending one.
    Missing,
}

/// Sort orders of [`Catalog::items_query`]; ties are broken by item id.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemSort {
    /// Natural title order ("v2" before "v10"), case and accents ignored.
    #[default]
    Title,
    /// Newest first (when the item's first content was first seen).
    Added,
    /// Largest first.
    Size,
    /// Newest release first; items without a year last.
    Year,
    /// Episodes first shown most recently first; without a date last.
    Aired,
}

/// Position after the last row of a page; pass it back to get the next page with the
/// same filter and sort.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemCursor {
    /// Sort value of the last row (natural title key, `added` or `size`).
    pub key: SortKey,
    /// Id of the last row (tie-breaker).
    pub id: i64,
}

/// A sort value inside an [`ItemCursor`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SortKey {
    Int(i64),
    Text(String),
}

/// One row of an item list.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemSummary {
    pub id: i64,
    /// Stable id (UI state, journals).
    pub uid: String,
    pub title: String,
    /// `inbox` | `proposed` | `accepted` | `filed`.
    pub status: String,
    /// Reading status, e.g. `unmarked`.
    pub reading: String,
    /// The item has a place (level values).
    pub placed: bool,
    /// Free-form fields (volume, year, isbn, …).
    pub fields: serde_json::Value,
    /// Breadcrumb, outermost first: the assigned path, or else the suggested one.
    pub path: Vec<PathNode>,
    /// `path` comes from a pending suggestion, not an assignment.
    pub path_suggested: bool,
    /// Confidence of the pending suggestion, if any.
    pub confidence: Option<f64>,
    /// Files (blobs) that still have a location.
    pub file_count: u64,
    /// For an item that is a folder of images (it has [`PAGE_ROLE`] files): its images
    /// that still have a location; 0 for other items.
    pub images: u64,
    /// Bytes of those files.
    pub size: u64,
    /// Unix seconds when the item's first content was first seen.
    pub added: i64,
    /// Some content is present at more than one path.
    pub has_duplicates: bool,
    /// Some content has only missing locations.
    pub has_missing: bool,
    /// Nothing of the item is on this computer: its files are online-only cloud files
    /// (Dropbox, OneDrive, iCloud). Either a placeholder item, whose content was never
    /// read (no blob yet), or an item whose files the cloud client made online-only.
    /// Organize leaves such items where they are.
    pub online_only: bool,
}

/// A page of items.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemPage {
    pub items: Vec<ItemSummary>,
    /// Cursor for the next page, `None` on the last page.
    pub next: Option<ItemCursor>,
}

/// Role of the images of an item that is a folder of images, other than its main one
/// (design §4).
pub const PAGE_ROLE: &str = "page";

/// An item with all its content.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemDetail {
    pub item: ItemSummary,
    /// Free-form fields (volume, year, isbn, …); same as `item.fields`.
    pub fields: serde_json::Value,
    pub blobs: Vec<BlobInfo>,
    /// Online-only files of the item whose content was never read (`hash` is `None`):
    /// all a placeholder item has until its file is downloaded.
    pub placeholders: Vec<LocationInfo>,
    /// Evidence about the item's blobs.
    pub signals: Vec<SignalInfo>,
    /// Applied tags of the item's tag groups (design §4.2).
    pub tags: Vec<crate::tags::ItemTag>,
    /// The pending suggestion with its reasons.
    pub suggestion: Option<Suggestion>,
    /// The product this item is a part of (a map of an adventure; design §6.5).
    pub part_of: Option<ItemLink>,
    /// Its parts (the maps, tokens and handouts of a product), by title.
    pub parts: Vec<ItemLink>,
}

/// Another item, named: a product or one of its parts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemLink {
    pub uid: String,
    pub title: String,
    /// Its item type (`Map`), if it has one.
    pub item_type: Option<String>,
}

impl ItemDetail {
    /// Whether the item is a folder of images (analysis gathered it, design §6): it
    /// has [`PAGE_ROLE`] files.
    pub fn is_image_folder(&self) -> bool {
        self.blobs.iter().any(|b| b.role == PAGE_ROLE)
    }
}

/// One signal of a blob (design §4, `signals`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SignalInfo {
    pub hash: ContentHash,
    pub source: String,
    pub key: String,
    pub value: String,
    pub confidence: f64,
}

/// A blob (file content) and where it currently lives.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BlobInfo {
    pub hash: ContentHash,
    pub size: u64,
    pub media_type: String,
    /// `main` | `alt-format` | `supplement` | `extra` | `page` (an image of a folder
    /// of images, [`PAGE_ROLE`]).
    pub role: String,
    pub preferred: bool,
    /// Previous content of the same file, if this blob replaced one.
    pub supersedes: Option<ContentHash>,
    /// Unix seconds when the content was first seen.
    pub first_seen: i64,
    pub locations: Vec<LocationInfo>,
}

/// A path holding a blob.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LocationInfo {
    /// Relative to the library root, `/`-separated, NFC.
    pub path: String,
    /// The path to use when touching the file: relative to the library root,
    /// `/`-separated, in the spelling found on disk (may differ from `path` in Unicode
    /// normalization, e.g. an NFD name on NTFS). Equals `path` when they agree.
    pub disk_path: String,
    /// Content at this path; `None` while pending (placeholder not hashed yet).
    pub hash: Option<ContentHash>,
    /// Item owning the content (or, for an online-only file never read, its placeholder
    /// item), if any.
    pub item_uid: Option<String>,
    pub size: u64,
    /// Modification time, nanoseconds since the Unix epoch.
    pub mtime: i64,
    /// `present` | `pending` | `missing` | `excluded`.
    pub state: String,
    /// The scan's file key (stat cache, `scan::platform::file_key`), when it has one.
    /// Internal: compared by readers that bind results to verified content (the
    /// search index's verified read, `docs/indexing.md` §5.3); not serialized.
    #[serde(skip)]
    pub file_key: Option<String>,
}

/// One content hash as the search index sees it (`docs/indexing.md` §5.1): its item and
/// how many of its locations are in each state. A hash is searchable while it has a
/// `present` or `pending` location, and read only from a `present` one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContentState {
    pub hash: ContentHash,
    pub item_uid: String,
    pub item_title: String,
    pub media_type: String,
    pub size: u64,
    pub present: u32,
    pub pending: u32,
    pub missing: u32,
    pub excluded: u32,
    /// When the reader last saved a position in the blob's item (unix seconds), if it
    /// was ever opened here (`reading_progress.updated`): the index reads recently
    /// opened books first (indexing §5.1).
    pub read_at: Option<i64>,
}

impl ContentState {
    /// Some location is on this computer or online-only (indexing §5.1: searchable).
    pub fn live(&self) -> bool {
        self.present > 0 || self.pending > 0
    }
}

/// Which content a search inside books covers: the item filter of the library browser
/// (place incl. descendants, tags, file type, status), plus a reading status and,
/// for "more in this book", a list of items.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContentFilter {
    pub items: ItemFilter,
    /// `unmarked`, `reading` or `read` ([`super::reading`]).
    pub reading: Option<String>,
    /// Only these items (uids); empty means any.
    pub item_uids: Vec<String>,
}

impl ContentFilter {
    /// Nothing is filtered.
    pub fn is_empty(&self) -> bool {
        let ItemFilter {
            text,
            status,
            place,
            tags,
            decades,
            formats,
            folder,
            reading,
            show,
            hide_types,
            list,
            sort: _,
            reverse: _,
        } = &self.items;
        text.is_none()
            && status.is_none()
            && place.is_empty()
            && tags.is_empty()
            && decades.is_empty()
            && formats.is_empty()
            && folder.as_deref().is_none_or(str::is_empty)
            && hide_types.is_empty()
            && reading.is_empty()
            && show.is_none()
            && *list == ItemList::All
            && self.reading.is_none()
            && self.item_uids.is_empty()
    }
}

/// One file of [`Catalog::cloud_files`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CloudFileRow {
    pub item_uid: String,
    pub item_title: String,
    /// Catalog path (relative, `/`-separated, NFC).
    pub path: String,
    /// The on-disk spelling of `path` (use it to touch the file).
    pub disk_path: String,
    /// Full size (an online-only file reports it too).
    pub size: u64,
    /// `present` | `pending`.
    pub state: String,
}

/// Content present at more than one path.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DuplicateGroup {
    pub hash: ContentHash,
    pub size: u64,
    pub media_type: String,
    pub item_uid: Option<String>,
    pub item_title: Option<String>,
    /// All present paths, sorted.
    pub paths: Vec<String>,
}

/// One tag group of [`Catalog::facet_counts`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FacetCount {
    pub id: String,
    pub label: String,
    /// Distinct values with matching items (`values` may hold fewer).
    pub total: usize,
    pub values: Vec<FacetValueCount>,
}

/// A value of a [`FacetCount`]: a tag (`node`), a decade (`decade`, e.g. 1990) or a
/// file type (`format`, e.g. `PDF`), or a
/// reading status (`reading`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FacetValueCount {
    pub node: Option<i64>,
    pub decade: Option<i64>,
    pub format: Option<String>,
    pub reading: Option<String>,
    /// `Horror`, `1990s`.
    pub name: String,
    pub count: u64,
}

/// A facet's values cut to `limit`, keeping the selected ones.
fn trimmed(
    id: String,
    label: String,
    all: Vec<FacetValueCount>,
    limit: usize,
    selected: impl Fn(&FacetValueCount) -> bool,
) -> FacetCount {
    let total = all.len();
    let mut values: Vec<FacetValueCount> = Vec::with_capacity(limit.min(total));
    let mut rest = Vec::new();
    for (i, value) in all.into_iter().enumerate() {
        if i < limit {
            values.push(value);
        } else if selected(&value) {
            rest.push(value);
        }
    }
    values.extend(rest);
    FacetCount {
        id,
        label,
        total,
        values,
    }
}

fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    super::natural_sort_key(a).cmp(&super::natural_sort_key(b))
}

/// Catalog-wide counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Stats {
    pub items: u64,
    pub items_inbox: u64,
    pub blobs: u64,
    pub locations_present: u64,
    pub locations_pending: u64,
    pub locations_missing: u64,
    /// Bytes on disk: sum over present locations (duplicates counted each time).
    pub total_bytes: u64,
    /// Bytes of distinct present content (duplicates counted once).
    pub unique_bytes: u64,
    /// Number of blobs present at more than one path.
    pub duplicate_groups: u64,
}

/// Items with their aggregates, one row per item, computed set-wise (no per-row
/// subqueries). Columns are referenced by name in [`summary_from_row`] and the filters.
/// `year`: the release year (the item's `year` field, else the suggested one, else what
/// its files or a movie's name say).
pub(crate) const ROWS_CTE: &str = "
WITH bstat AS (
  SELECT hash,
         count(DISTINCT CASE WHEN state = 'present' THEN COALESCE(file_key, path) END)
           AS present,
         sum(state IN ('present', 'pending')) AS live,
         sum(state = 'missing') AS gone,
         sum(state = 'present') AS here,
         sum(state = 'pending') AS cloud
  FROM locations WHERE hash IS NOT NULL AND state != 'excluded' GROUP BY hash),
pstat AS (
  SELECT item_id, count(*) AS files, sum(size) AS size, min(mtime) AS seen,
         sum(state = 'pending') AS cloud, sum(state = 'missing') AS gone
  FROM locations WHERE item_id IS NOT NULL AND state != 'excluded' GROUP BY item_id),
istat AS (
  SELECT b.item_id,
         count(s.hash) AS files,
         max(b.role = 'page') AS folder,
         COALESCE(sum(CASE WHEN s.hash IS NOT NULL THEN b.size END), 0) AS size,
         min(b.first_seen) AS added,
         max(COALESCE(s.present, 0) > 1 AND NOT (b.role = 'extra' AND v.videos)) AS dup,
         max(COALESCE(s.gone > 0 AND s.live = 0, 0)) AS missing,
         max(COALESCE(s.here, 0) > 0) AS here,
         max(COALESCE(s.cloud, 0) > 0) AS cloud
  FROM blobs b LEFT JOIN bstat s ON s.hash = b.hash
  -- Files beside videos are the same in many releases: no duplicates.
  CROSS JOIN (SELECT EXISTS (SELECT 1 FROM node_types WHERE id IN ('movie', 'show') AND hierarchical = 1) AS videos) v
  WHERE b.item_id IS NOT NULL GROUP BY b.item_id),
rows AS (
  SELECT i.id, i.uid, i.title, i.status, i.reading,
         EXISTS (SELECT 1 FROM item_tags t JOIN nodes n ON n.id = t.node_id
                 JOIN node_types ty ON ty.id = n.type_id
                 WHERE t.item_id = i.id AND t.state = 'applied' AND ty.hierarchical) AS placed,
         i.fields, i.sort_title,
         COALESCE(a.files, 0) + COALESCE(p.files, 0) AS files,
         CASE WHEN COALESCE(a.folder, 0) THEN a.files ELSE 0 END AS images,
         COALESCE(a.size, 0) + COALESCE(p.size, 0) AS size,
         COALESCE(a.added, p.seen / 1000000000, 0) AS added, COALESCE(a.dup, 0) AS dup,
         COALESCE(a.missing, 0) OR COALESCE(p.gone > 0 AND p.cloud = 0, 0) AS missing,
         g.confidence AS confidence,
         EXISTS (SELECT 1 FROM suggestion_nodes sn WHERE sn.item_id = i.id) AS suggested,
         NOT COALESCE(a.here, 0) AND (COALESCE(a.cloud, 0) OR COALESCE(p.cloud, 0) > 0)
           AS online_only,
         CAST(COALESCE(CASE WHEN json_valid(i.fields) THEN json_extract(i.fields, '$.year') END,
                       CASE WHEN json_valid(g.fields) THEN json_extract(g.fields, '$.year') END,
                       (SELECT substr(s.value, 1, 4) FROM blobs b JOIN signals s ON s.hash = b.hash
                        WHERE b.item_id = i.id AND s.key = 'year'
                        ORDER BY s.source LIKE 'provider:%', s.confidence DESC LIMIT 1),
                       (SELECT archivist_year(l.path) FROM blobs b JOIN locations l ON l.hash = b.hash
                        WHERE b.item_id = i.id AND b.role = 'main' AND l.state <> 'excluded'
                        ORDER BY b.preferred DESC, l.path LIMIT 1))
              AS INTEGER) AS year
  FROM items i
  LEFT JOIN istat a ON a.item_id = i.id
  LEFT JOIN pstat p ON p.item_id = i.id
  LEFT JOIN suggestions g ON g.item_id = i.id)
";

/// [`ROWS_CTE`] for the one item whose uid is `?1`: its statistics are computed from its
/// own files only. SQLite doesn't narrow the grouped statistics by the outer `WHERE`, so
/// the full CTE costs a pass over the whole catalog for every item it is asked for.
static ROWS_CTE_ONE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    const ITEM: &str = "(SELECT id FROM items WHERE uid = ?1)";
    let mut sql = ROWS_CTE.to_owned();
    for (from, to) in [
        (
            "FROM locations WHERE hash IS NOT NULL AND",
            format!(
                "FROM locations WHERE hash IN (SELECT hash FROM blobs WHERE item_id = {ITEM}) AND"
            ),
        ),
        (
            "FROM locations WHERE item_id IS NOT NULL AND",
            format!("FROM locations WHERE item_id = {ITEM} AND"),
        ),
        (
            "WHERE b.item_id IS NOT NULL GROUP BY b.item_id",
            format!("WHERE b.item_id = {ITEM} GROUP BY b.item_id"),
        ),
        (
            "LEFT JOIN suggestions g ON g.item_id = i.id)",
            "LEFT JOIN suggestions g ON g.item_id = i.id WHERE i.uid = ?1)".to_owned(),
        ),
    ] {
        assert_eq!(sql.matches(from).count(), 1, "ROWS_CTE changed: {from}");
        sql = sql.replace(from, &to);
    }
    sql
});

const ROW_COLUMNS: &str = "r.id, r.uid, r.title, r.status, r.reading, r.placed, r.fields, \
     r.files, r.size, r.added, r.dup, r.missing, r.confidence, r.suggested, \
     r.online_only, r.images";
/// Columns in [`ROW_COLUMNS`].
const ROW_COLUMN_COUNT: usize = 16;

/// A summary row plus where its breadcrumb comes from.
struct RawRow {
    summary: ItemSummary,
    crumb: Option<PathOf>,
}

fn summary_from_row(row: &Row<'_>) -> rusqlite::Result<RawRow> {
    let fields: String = row.get(6)?;
    let placed: bool = row.get(5)?;
    let suggested: bool = row.get(13)?;
    Ok(RawRow {
        summary: ItemSummary {
            id: row.get(0)?,
            uid: row.get(1)?,
            title: row.get(2)?,
            status: row.get(3)?,
            reading: row.get(4)?,
            placed,
            fields: serde_json::from_str(&fields).unwrap_or(serde_json::Value::Null),
            path: Vec::new(),
            path_suggested: !placed && suggested,
            confidence: row.get(12)?,
            file_count: row.get(7)?,
            size: row.get(8)?,
            added: row.get(9)?,
            has_duplicates: row.get(10)?,
            has_missing: row.get(11)?,
            online_only: row.get(14)?,
            images: row.get(15)?,
        },
        crumb: if placed {
            Some(PathOf::Item)
        } else if suggested {
            Some(PathOf::Suggestion)
        } else {
            None
        },
    })
}

/// Turn free text into a safe FTS5 query: every word quoted and prefix-matched.
fn fts_query(text: &str) -> Option<String> {
    let terms: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| format!("\"{word}\"*"))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

/// `WHERE` conditions (over `rows r`) for a filter, appending their arguments.
fn filter_sql(conn: &Connection, filter: &ItemFilter, args: &mut Vec<Value>) -> Result<String> {
    // Items whose files are all excluded by the scan rules are not listed or counted
    // (review C29); they still open by uid.
    let mut sql = String::from(concat!(" WHERE r.id NOT IN (", excluded_items_sql!(), ")"));
    if let Some(query) = filter.text.as_deref().and_then(fts_query) {
        args.push(Value::Text(query));
        sql += &format!(
            " AND r.id IN (SELECT rowid FROM items_fts WHERE items_fts MATCH ?{})",
            args.len()
        );
    }
    if let Some(status) = &filter.status {
        args.push(Value::Text(status.clone()));
        sql += &format!(" AND r.status = ?{}", args.len());
    }
    if !filter.place.is_empty() {
        args.push(Value::Text(
            serde_json::to_string(&filter.place).expect("ids serialize"),
        ));
        let k = args.len();
        sql += &format!(
            " AND r.id IN (
                SELECT t.item_id FROM item_tags t
                WHERE t.state = 'applied' AND t.node_id IN (SELECT value FROM json_each(?{k}))
                GROUP BY t.item_id
                HAVING count(DISTINCT t.node_id) = (SELECT count(DISTINCT value) FROM json_each(?{k})))"
        );
    }
    if !filter.tags.is_empty() {
        args.push(Value::Text(
            serde_json::to_string(&filter.tags).expect("ids serialize"),
        ));
        let k = args.len();
        // Set-wise: items having a tag of every facet asked for.
        sql += &format!(
            " AND r.id IN (
                SELECT t.item_id FROM item_tags t JOIN nodes n ON n.id = t.node_id
                WHERE t.state = 'applied' AND t.node_id IN (SELECT value FROM json_each(?{k}))
                GROUP BY t.item_id
                HAVING count(DISTINCT n.type_id) = (SELECT count(DISTINCT type_id) FROM nodes
                  WHERE id IN (SELECT value FROM json_each(?{k}))))"
        );
    }
    if let Some(folder) = filter
        .folder
        .as_deref()
        .map(crate::bulk::folder_key)
        .filter(|f| !f.is_empty())
    {
        args.push(Value::Text(folder));
        sql += &format!(
            " AND r.id IN (SELECT item_id FROM ({}) WHERE {})",
            *crate::bulk::ITEM_PATHS_SQL,
            crate::bulk::under_sql(args.len())
        );
    }
    if !filter.reading.is_empty() {
        args.push(Value::Text(
            serde_json::to_string(&filter.reading).expect("statuses serialize"),
        ));
        sql += &format!(
            " AND r.reading IN (SELECT value FROM json_each(?{}))",
            args.len()
        );
    }
    if let Some(show) = &filter.show {
        args.push(Value::Text(
            serde_json::to_string(&super::shows::ids(conn, show)?).expect("ids serialize"),
        ));
        sql += &format!(
            " AND r.id IN (SELECT value FROM json_each(?{}))",
            args.len()
        );
    }
    if !filter.hide_types.is_empty() {
        args.push(Value::Text(
            serde_json::to_string(&filter.hide_types).expect("names serialize"),
        ));
        let k = args.len();
        sql += &format!(
            " AND r.id NOT IN (
                SELECT t.item_id FROM item_tags t JOIN nodes n ON n.id = t.node_id
                WHERE t.state = 'applied' AND n.type_id = '{}'
                  AND n.name IN (SELECT value FROM json_each(?{k})))",
            crate::tags::TYPE
        );
    }
    if !filter.decades.is_empty() {
        args.push(Value::Text(
            serde_json::to_string(&filter.decades).expect("decades serialize"),
        ));
        let k = args.len();
        sql += &format!(
            " AND r.year BETWEEN 1800 AND 2199
              AND (r.year / 10) * 10 IN (SELECT value FROM json_each(?{k}))"
        );
    }
    if !filter.formats.is_empty() {
        args.push(Value::Text(
            serde_json::to_string(&filter.formats).expect("formats serialize"),
        ));
        let k = args.len();
        sql += &format!(
            " AND r.id IN (SELECT f.item_id FROM ({}) f
                           WHERE f.format IN (SELECT value FROM json_each(?{k})))",
            crate::format::ITEM_FORMATS_SQL
        );
    }
    sql += match filter.list {
        ItemList::All => "",
        ItemList::Inbox => " AND r.status IN ('inbox', 'proposed')",
        ItemList::Unsorted => " AND NOT r.placed",
        ItemList::Duplicates => " AND r.dup",
        ItemList::Matched => {
            " AND EXISTS (SELECT 1 FROM items a WHERE a.id = r.id AND a.assigned_by = 'auto')"
        }
        ItemList::Missing => " AND r.missing",
    };
    Ok(sql)
}

/// When an episode was first shown (`2002-06-02`), `''` when unknown: a daily show's
/// number is its date.
const AIRED_SQL: &str = "COALESCE(
  CASE WHEN json_valid(r.fields) THEN json_extract(r.fields, '$.aired') END,
  (SELECT json_extract(g.fields, '$.aired') FROM suggestions g
   WHERE g.item_id = r.id AND json_valid(g.fields)),
  (SELECT s.value FROM blobs b JOIN signals s ON s.hash = b.hash
   WHERE b.item_id = r.id AND s.key = 'aired'
   ORDER BY s.source LIKE 'provider:%', s.confidence DESC LIMIT 1),
  (SELECT archivist_aired(l.path) FROM blobs b JOIN locations l ON l.hash = b.hash
   WHERE b.item_id = r.id AND b.role = 'main' AND l.state <> 'excluded'
   ORDER BY b.preferred DESC, l.path LIMIT 1),
  '')";

impl Catalog {
    /// List items matching `filter` in `filter.sort` order. Pass the previous page's
    /// `next` as `after` to continue; pages are stable under concurrent inserts (keyset
    /// pagination, no OFFSET). A cursor from another sort order is an error.
    pub fn items_query(
        &self,
        filter: &ItemFilter,
        after: Option<&ItemCursor>,
        limit: usize,
    ) -> Result<ItemPage> {
        let limit = limit.clamp(1, MAX_PAGE);
        let mut args: Vec<Value> = Vec::new();
        let (key_expr, ascending) = match filter.sort {
            ItemSort::Title => ("r.sort_title", true),
            ItemSort::Added => ("r.added", false),
            ItemSort::Size => ("r.size", false),
            ItemSort::Year => ("COALESCE(r.year, 0)", false),
            ItemSort::Aired => (AIRED_SQL, false),
        };
        let ascending = ascending != filter.reverse;
        let mut sql = format!("{ROWS_CTE} SELECT {ROW_COLUMNS}, {key_expr} FROM rows r");
        sql += &filter_sql(self.conn(), filter, &mut args)?;
        if let Some(cursor) = after {
            let key = match (&cursor.key, filter.sort) {
                (SortKey::Text(text), ItemSort::Title | ItemSort::Aired) => {
                    Value::Text(text.clone())
                }
                (SortKey::Int(n), ItemSort::Added | ItemSort::Size | ItemSort::Year) => {
                    Value::Integer(*n)
                }
                _ => {
                    return Err(Error::Conflict(
                        "the list cursor does not match the sort order".into(),
                    ))
                }
            };
            args.push(key);
            let k = args.len();
            args.push(Value::Integer(cursor.id));
            let id = args.len();
            let cmp = if ascending { '>' } else { '<' };
            sql += &format!(" AND ({key_expr} {cmp} ?{k} OR ({key_expr} = ?{k} AND r.id > ?{id}))");
        }
        let direction = if ascending { "ASC" } else { "DESC" };
        // Fetch one extra row to learn whether another page follows.
        sql += &format!(" ORDER BY {key_expr} {direction}, r.id LIMIT {}", limit + 1);

        let mut rows = {
            let mut stmt = self.conn().prepare(&sql)?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(args), |r| {
                    let key = match r.get::<_, Value>(ROW_COLUMN_COUNT)? {
                        Value::Integer(n) => SortKey::Int(n),
                        Value::Text(text) => SortKey::Text(text),
                        _ => SortKey::Text(String::new()),
                    };
                    Ok((summary_from_row(r)?, key))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let next = if rows.len() > limit {
            rows.truncate(limit);
            rows.last().map(|(last, key)| ItemCursor {
                key: key.clone(),
                id: last.summary.id,
            })
        } else {
            None
        };
        let items = self.with_breadcrumbs(rows.into_iter().map(|(row, _)| row).collect())?;
        Ok(ItemPage { items, next })
    }

    /// "Browse by": for each active tag group (and [`crate::tags::DECADE`] and
    /// [`crate::format::FILE_TYPE`], the latter only with two types or more), its values
    /// with the number of items matching `filter`, most items first, at most `limit`
    /// per group (values `filter` selects are always included). A group's own
    /// selection is left out of the filter for its counts, so its other values show
    /// what choosing them too would add (OR within a group). Groups without values are
    /// left out; `only` restricts the answer to one group.
    pub fn facet_counts(
        &self,
        filter: &ItemFilter,
        only: Option<&str>,
        limit: usize,
    ) -> Result<Vec<FacetCount>> {
        let conn = self.conn();
        let limit = limit.max(1);
        let facets: Vec<(String, String)> = crate::tags::active_facets(conn)?
            .into_iter()
            .filter(|(id, _)| only.is_none_or(|o| o == id))
            .collect();
        // The facet of each selected tag.
        let mut selected: HashMap<String, Vec<i64>> = HashMap::new();
        if !filter.tags.is_empty() {
            let ids = serde_json::to_string(&filter.tags).expect("ids serialize");
            let mut stmt = conn.prepare_cached(
                "SELECT id, type_id FROM nodes WHERE id IN (SELECT value FROM json_each(?1))",
            )?;
            for row in
                stmt.query_map([ids], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
            {
                let (id, facet) = row?;
                selected.entry(facet).or_default().push(id);
            }
        }
        // Values per facet for a filter: (facet, id, name, count), most items first.
        let values =
            |filter: &ItemFilter, facets: &[&str]| -> Result<Vec<(String, i64, String, u64)>> {
                if facets.is_empty() {
                    return Ok(Vec::new());
                }
                let mut args: Vec<Value> = Vec::new();
                let mut sql = format!("{ROWS_CTE}, m AS (SELECT r.id FROM rows r");
                sql += &filter_sql(self.conn(), filter, &mut args)?;
                args.push(Value::Text(
                    serde_json::to_string(facets).expect("facets serialize"),
                ));
                sql += &format!(
                    ") SELECT n.type_id, n.id, n.name, count(*) AS c FROM m
                   JOIN item_tags t ON t.item_id = m.id AND t.state = 'applied'
                   JOIN nodes n ON n.id = t.node_id
                   WHERE n.type_id IN (SELECT value FROM json_each(?{}))
                   GROUP BY n.id ORDER BY n.type_id, c DESC, n.sort_name, n.id",
                    args.len()
                );
                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt
                    .query_map(rusqlite::params_from_iter(args), |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, String>(2)?,
                            u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                        ))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            };
        let mut found: HashMap<String, Vec<FacetValueCount>> = HashMap::new();
        let mut collect = |rows: Vec<(String, i64, String, u64)>| {
            for (facet, id, name, count) in rows {
                found.entry(facet).or_default().push(FacetValueCount {
                    node: Some(id),
                    decade: None,
                    format: None,
                    reading: None,
                    name,
                    count,
                });
            }
        };
        // Facets without a selection of their own share one query.
        let plain: Vec<&str> = facets
            .iter()
            .map(|(id, _)| id.as_str())
            .filter(|id| !selected.contains_key(*id))
            .collect();
        collect(values(filter, &plain)?);
        for (facet, ids) in &selected {
            if !facets.iter().any(|(id, _)| id == facet) {
                continue;
            }
            let mut without = filter.clone();
            without.tags.retain(|t| !ids.contains(t));
            collect(values(&without, &[facet.as_str()])?);
        }
        let mut out = Vec::new();
        for (id, label) in facets {
            let Some(all) = found.remove(&id) else {
                continue;
            };
            out.push(trimmed(id, label, all, limit, |v| {
                v.node.is_some_and(|n| filter.tags.contains(&n))
            }));
        }
        if only.is_none_or(|o| o == crate::tags::DECADE) {
            let mut without = filter.clone();
            without.decades.clear();
            let mut args: Vec<Value> = Vec::new();
            let mut sql = format!("{ROWS_CTE}, m AS (SELECT r.year FROM rows r");
            sql += &filter_sql(conn, &without, &mut args)?;
            sql += ") SELECT (m.year / 10) * 10 AS d, count(*) AS c FROM m
                     WHERE m.year BETWEEN 1800 AND 2199 GROUP BY d ORDER BY c DESC, d DESC";
            let mut stmt = conn.prepare(&sql)?;
            let all: Vec<FacetValueCount> = stmt
                .query_map(rusqlite::params_from_iter(args), |r| {
                    let decade: i64 = r.get(0)?;
                    Ok(FacetValueCount {
                        node: None,
                        decade: Some(decade),
                        format: None,
                        reading: None,
                        name: crate::tags::decade_name(decade),
                        count: u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            if !all.is_empty() {
                out.push(trimmed(
                    crate::tags::DECADE.into(),
                    crate::tags::DECADE_LABEL.into(),
                    all,
                    limit,
                    |v| v.decade.is_some_and(|d| filter.decades.contains(&d)),
                ));
            }
        }
        if only.is_none_or(|o| o == crate::format::FILE_TYPE) {
            let mut without = filter.clone();
            without.formats.clear();
            let mut args: Vec<Value> = Vec::new();
            let mut sql = format!("{ROWS_CTE}, m AS (SELECT r.id FROM rows r");
            sql += &filter_sql(conn, &without, &mut args)?;
            sql += &format!(
                ") SELECT f.format, count(DISTINCT f.item_id) AS c
                   FROM ({}) f JOIN m ON m.id = f.item_id
                   WHERE f.format IS NOT NULL GROUP BY f.format ORDER BY c DESC, f.format",
                crate::format::ITEM_FORMATS_SQL
            );
            let mut stmt = conn.prepare(&sql)?;
            let all: Vec<FacetValueCount> = stmt
                .query_map(rusqlite::params_from_iter(args), |r| {
                    let format: String = r.get(0)?;
                    Ok(FacetValueCount {
                        node: None,
                        decade: None,
                        name: format.clone(),
                        format: Some(format),
                        reading: None,
                        count: u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            // One type for everything says nothing: the group shows once there is a
            // choice (or a type is chosen).
            if all.len() > 1 || !filter.formats.is_empty() {
                out.push(trimmed(
                    crate::format::FILE_TYPE.into(),
                    crate::format::FILE_TYPE_LABEL.into(),
                    all,
                    limit,
                    |v| {
                        v.format
                            .as_ref()
                            .is_some_and(|f| filter.formats.contains(f))
                    },
                ));
            }
        }
        if only.is_none_or(|o| o == super::reading::STATUS) {
            let mut without = filter.clone();
            without.reading.clear();
            let mut args: Vec<Value> = Vec::new();
            let mut sql = format!("{ROWS_CTE} SELECT r.reading, count(*) FROM rows r");
            sql += &filter_sql(conn, &without, &mut args)?;
            sql += " GROUP BY r.reading";
            let counts: HashMap<String, i64> = conn
                .prepare(&sql)?
                .query_map(rusqlite::params_from_iter(args), |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .collect::<rusqlite::Result<_>>()?;
            let all: Vec<FacetValueCount> = super::reading::STATUSES
                .iter()
                .filter_map(|status| {
                    Some(FacetValueCount {
                        node: None,
                        decade: None,
                        format: None,
                        reading: Some((*status).to_owned()),
                        name: (*status).to_owned(),
                        count: u64::try_from(*counts.get(*status)?).unwrap_or(0),
                    })
                })
                .collect();
            // Nothing begun yet: nothing to choose.
            if all.len() > 1 || !filter.reading.is_empty() {
                out.push(trimmed(
                    super::reading::STATUS.into(),
                    super::reading::STATUS_LABEL.into(),
                    all,
                    limit.max(super::reading::STATUSES.len()),
                    |_| true,
                ));
            }
        }
        Ok(out)
    }

    /// Number of items matching `filter` (its sort is ignored).
    pub fn items_count(&self, filter: &ItemFilter) -> Result<u64> {
        let mut args: Vec<Value> = Vec::new();
        let mut sql = format!("{ROWS_CTE} SELECT count(*) FROM rows r");
        sql += &filter_sql(self.conn(), filter, &mut args)?;
        let n: i64 = self
            .conn()
            .query_row(&sql, rusqlite::params_from_iter(args), |r| r.get(0))?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// Fill in the breadcrumbs of `rows`: the place, or else the suggested one.
    fn with_breadcrumbs(&self, rows: Vec<RawRow>) -> Result<Vec<ItemSummary>> {
        let conn = self.conn();
        let paths = crate::ontology::Paths::new(conn)?;
        rows.into_iter()
            .map(|row| {
                let mut summary = row.summary;
                if let Some(of) = row.crumb {
                    summary.path = paths.get(conn, of, summary.id)?;
                }
                Ok(summary)
            })
            .collect()
    }

    /// The summary row of one item.
    fn item_summary(&self, uid: &str) -> Result<Option<ItemSummary>> {
        let sql = format!(
            "{} SELECT {ROW_COLUMNS} FROM rows r WHERE r.uid = ?1",
            *ROWS_CTE_ONE
        );
        let row = self
            .conn()
            .query_row(&sql, [uid], summary_from_row)
            .optional()?;
        Ok(self.with_breadcrumbs(row.into_iter().collect())?.pop())
    }

    /// An item with its blobs, their locations and signals, its free tags and its
    /// pending suggestion, or `None` if `uid` is unknown.
    /// The items read most recently (where the reader saved a position), newest first, at
    /// most `limit`: File › Open Recent Document and the Recent list.
    pub fn recent_items(&self, limit: usize) -> Result<Vec<ItemSummary>> {
        let uids: Vec<String> = self
            .conn()
            .prepare_cached(
                "SELECT i.uid FROM reading_progress p JOIN items i ON i.id = p.item_id
                 ORDER BY p.updated DESC, i.id DESC LIMIT ?1",
            )?
            .query_map([limit as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut out = Vec::with_capacity(uids.len());
        for uid in uids {
            if let Some(item) = self.item_summary(&uid)? {
                out.push(item);
            }
        }
        Ok(out)
    }

    pub fn item_get(&self, uid: &str) -> Result<Option<ItemDetail>> {
        let Some(item) = self.item_summary(uid)? else {
            return Ok(None);
        };
        self.item_detail(item).map(Some)
    }

    /// [`Catalog::item_get`] for an item whose summary row is at hand (a row of
    /// [`Catalog::items_query`]): its blobs, locations, signals, tags and suggestion,
    /// without computing the row again (which aggregates over the whole catalog).
    pub fn item_detail(&self, item: ItemSummary) -> Result<ItemDetail> {
        let uid = item.uid.clone();
        let uid = uid.as_str();
        let conn = self.conn();
        let mut blob_stmt = conn.prepare_cached(
            "SELECT hash, size, media_type, role, preferred, supersedes, first_seen
             FROM blobs WHERE item_id = ?1 ORDER BY preferred DESC, first_seen, hash",
        )?;
        let mut blobs = blob_stmt
            .query_map([item.id], |r| {
                Ok(BlobInfo {
                    hash: r.get(0)?,
                    size: r.get(1)?,
                    media_type: r.get(2)?,
                    role: r.get(3)?,
                    preferred: r.get(4)?,
                    supersedes: r.get(5)?,
                    first_seen: r.get(6)?,
                    locations: Vec::new(),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut signal_stmt = conn.prepare_cached(
            "SELECT source, key, value, confidence FROM signals WHERE hash = ?1
             ORDER BY source, key, confidence DESC, value",
        )?;
        let mut signals = Vec::new();
        // The folder of the item's video: a file many movies share is shown there.
        let mut home: Option<String> = None;
        for blob in &mut blobs {
            let hash = blob.hash;
            blob.locations = self.blob_locations(&hash, Some(&item.uid))?;
            if blob.role != "extra" {
                let first = blob.locations.first().map(|l| l.path.as_str());
                if let Some(path) = first.filter(|p| home.is_none() && crate::video::is_video(p)) {
                    home = Some(path.rsplit_once('/').map_or("", |(dir, _)| dir).to_owned());
                }
            } else if let Some(home) = home.as_ref().filter(|_| blob.locations.len() > 1) {
                let inside = |l: &LocationInfo| {
                    l.path
                        .strip_prefix(home.as_str())
                        .is_some_and(|rest| home.is_empty() || rest.starts_with('/'))
                };
                if blob.locations.iter().any(inside) {
                    blob.locations.retain(inside);
                }
            }
            for signal in signal_stmt.query_map([hash], |r| {
                Ok(SignalInfo {
                    hash,
                    source: r.get(0)?,
                    key: r.get(1)?,
                    value: r.get(2)?,
                    confidence: r.get(3)?,
                })
            })? {
                signals.push(signal?);
            }
        }
        let placeholders = conn
            .prepare_cached(
                "SELECT path, size, mtime, state, COALESCE(disk_path, path), file_key
                 FROM locations WHERE item_id = ?1 ORDER BY path",
            )?
            .query_map([item.id], |r| {
                Ok(LocationInfo {
                    path: r.get(0)?,
                    disk_path: r.get(4)?,
                    hash: None,
                    item_uid: Some(item.uid.clone()),
                    size: r.get(1)?,
                    mtime: r.get(2)?,
                    state: r.get(3)?,
                    file_key: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let tags = crate::tags::item_tags(conn, item.id)?;
        let suggestion = self.suggestion_get(uid)?;
        let link = |r: &rusqlite::Row<'_>| -> rusqlite::Result<ItemLink> {
            Ok(ItemLink {
                uid: r.get(0)?,
                title: r.get(1)?,
                item_type: r.get(2)?,
            })
        };
        const TYPE_OF: &str = "(SELECT n.name FROM item_tags t JOIN nodes n ON n.id = t.node_id
             WHERE t.item_id = i.id AND t.state = 'applied' AND n.type_id = 'type' LIMIT 1)";
        let part_of = conn
            .prepare_cached(&format!(
                "SELECT i.uid, i.title, {TYPE_OF} FROM items i
                 WHERE i.id = (SELECT part_of FROM items WHERE id = ?1)"
            ))?
            .query_row([item.id], link)
            .optional()?;
        let parts = conn
            .prepare_cached(&format!(
                "SELECT i.uid, i.title, {TYPE_OF} FROM items i WHERE i.part_of = ?1
                 ORDER BY i.sort_title, i.id"
            ))?
            .query_map([item.id], link)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ItemDetail {
            fields: item.fields.clone(),
            item,
            blobs,
            placeholders,
            signals,
            tags,
            suggestion,
            part_of,
            parts,
        })
    }

    /// Every location of blob `hash` (present, pending, missing or excluded), sorted by
    /// path, with `item_uid` set to `item_uid`.
    fn blob_locations(
        &self,
        hash: &ContentHash,
        item_uid: Option<&str>,
    ) -> Result<Vec<LocationInfo>> {
        Ok(self
            .conn()
            .prepare_cached(
                "SELECT path, size, mtime, state, COALESCE(disk_path, path), file_key
                 FROM locations WHERE hash = ?1 ORDER BY path",
            )?
            .query_map([hash], |r| {
                Ok(LocationInfo {
                    path: r.get(0)?,
                    disk_path: r.get(4)?,
                    hash: Some(*hash),
                    item_uid: item_uid.map(str::to_owned),
                    size: r.get(1)?,
                    mtime: r.get(2)?,
                    state: r.get(3)?,
                    file_key: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The uid of the item owning blob `hash`: `None` for a blob of no item, and
    /// [`Error::HashNotFound`] for an unknown blob.
    pub fn item_uid_by_hash(&self, hash: &ContentHash) -> Result<Option<String>> {
        self.conn()
            .prepare_cached(
                "SELECT i.uid FROM blobs b LEFT JOIN items i ON i.id = b.item_id
                 WHERE b.hash = ?1",
            )?
            .query_row([hash], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .ok_or_else(|| Error::HashNotFound(hash.to_string()))
    }

    /// Every location of blob `hash` (all states; check `state`, `size` and `mtime`
    /// before reading the file), sorted by path, with the owning item's uid.
    /// [`Error::HashNotFound`] for an unknown blob.
    pub fn locations_by_hash(&self, hash: &ContentHash) -> Result<Vec<LocationInfo>> {
        let uid = self.item_uid_by_hash(hash)?;
        self.blob_locations(hash, uid.as_deref())
    }

    /// Every blob that belongs to an item, with the state of its locations
    /// ([`ContentState`]); with a `filter`, only blobs of the items it selects (the
    /// browser's item filter, evaluated by the same SQL as [`Catalog::items_query`]).
    /// The search index reconciles with this (`docs/indexing.md` §5.1) and resolves a
    /// search's filters to content hashes with it (§6.1).
    pub fn content_states(&self, filter: Option<&ContentFilter>) -> Result<Vec<ContentState>> {
        let mut args: Vec<Value> = Vec::new();
        let select = "SELECT b.hash, i.uid, i.title, b.media_type, b.size,
                    COALESCE(sum(l.state = 'present'), 0), COALESCE(sum(l.state = 'pending'), 0),
                    COALESCE(sum(l.state = 'missing'), 0), COALESCE(sum(l.state = 'excluded'), 0),
                    (SELECT rp.updated FROM reading_progress rp WHERE rp.item_id = i.id)
             FROM blobs b JOIN items i ON i.id = b.item_id
             LEFT JOIN locations l ON l.hash = b.hash";
        let sql = match filter.filter(|f| !f.is_empty()) {
            None => format!("{select} GROUP BY b.hash"),
            Some(filter) => {
                let mut items = format!(
                    "SELECT r.id FROM rows r{}",
                    filter_sql(self.conn(), &filter.items, &mut args)?
                );
                if let Some(reading) = &filter.reading {
                    args.push(Value::Text(reading.clone()));
                    items += &format!(" AND r.reading = ?{}", args.len());
                }
                if !filter.item_uids.is_empty() {
                    args.push(Value::Text(
                        serde_json::to_string(&filter.item_uids).expect("uids serialize"),
                    ));
                    items += &format!(
                        " AND r.uid IN (SELECT value FROM json_each(?{}))",
                        args.len()
                    );
                }
                format!("{ROWS_CTE} {select} WHERE b.item_id IN ({items}) GROUP BY b.hash")
            }
        };
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
            Ok(ContentState {
                hash: r.get(0)?,
                item_uid: r.get(1)?,
                item_title: r.get(2)?,
                media_type: r.get(3)?,
                size: r.get(4)?,
                present: r.get(5)?,
                pending: r.get(6)?,
                missing: r.get(7)?,
                excluded: r.get(8)?,
                read_at: r.get(9)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Page counts known from PDF info (the `pdfinfo` extractor's `page_count` signal),
    /// per content hash: what the search index's size and time estimate starts from
    /// (`docs/indexing.md` §2.1, §4.4). Hashes without one are left out.
    pub fn page_counts(&self) -> Result<std::collections::HashMap<ContentHash, u32>> {
        let mut stmt = self.conn().prepare(
            "SELECT hash, max(CAST(value AS INTEGER)) FROM signals
             WHERE source = ?1 AND key = 'page_count' GROUP BY hash",
        )?;
        let rows = stmt.query_map([crate::extract::SOURCE_PDFINFO], |r| {
            Ok((r.get::<_, ContentHash>(0)?, r.get::<_, Option<i64>>(1)?))
        })?;
        let mut out = std::collections::HashMap::new();
        for row in rows {
            let (hash, pages) = row?;
            if let Some(pages) = pages.and_then(|p| u32::try_from(p).ok()).filter(|p| *p > 0) {
                out.insert(hash, pages);
            }
        }
        Ok(out)
    }

    /// Every later version of blob `hash`: the blobs that replaced it at its path
    /// (`blobs.supersedes`), the ones that replaced those, and so on, newest first (by
    /// when the content was first seen). At most [`MAX_VERSIONS`] are followed, so a
    /// damaged catalog with a cycle cannot loop. Empty for a blob nothing replaced
    /// (or an unknown one).
    pub fn newer_versions(&self, hash: &ContentHash) -> Result<Vec<ContentHash>> {
        let mut stmt = self
            .conn()
            .prepare_cached("SELECT hash, first_seen FROM blobs WHERE supersedes = ?1")?;
        let mut seen = std::collections::HashSet::from([*hash]);
        let mut found: Vec<(i64, ContentHash)> = Vec::new();
        let mut queue = std::collections::VecDeque::from([*hash]);
        while let Some(at) = queue.pop_front() {
            let rows = stmt
                .query_map([at], |r| {
                    Ok((r.get::<_, ContentHash>(0)?, r.get::<_, i64>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (newer, first_seen) in rows {
                if found.len() >= MAX_VERSIONS || !seen.insert(newer) {
                    continue;
                }
                found.push((first_seen, newer));
                queue.push_back(newer);
            }
        }
        found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        Ok(found.into_iter().map(|(_, h)| h).collect())
    }

    /// The catalog row of one path (relative, `/`-separated; NFC-normalized here): an
    /// exact lookup by catalog path. Use the returned `disk_path` to touch the file.
    pub fn location_get(&self, path: &str) -> Result<Option<LocationInfo>> {
        use unicode_normalization::UnicodeNormalization;
        let path: String = path.nfc().collect();
        Ok(self
            .conn()
            .prepare_cached(
                "SELECT l.path, l.hash, i.uid, l.size, l.mtime, l.state,
                        COALESCE(l.disk_path, l.path), l.file_key FROM locations l
                 LEFT JOIN blobs b ON b.hash = l.hash
                 LEFT JOIN items i ON i.id = COALESCE(b.item_id, l.item_id)
                 WHERE l.path = ?1",
            )?
            .query_row([path], |r| {
                Ok(LocationInfo {
                    path: r.get(0)?,
                    disk_path: r.get(6)?,
                    hash: r.get(1)?,
                    item_uid: r.get(2)?,
                    size: r.get(3)?,
                    mtime: r.get(4)?,
                    state: r.get(5)?,
                    file_key: r.get(7)?,
                })
            })
            .optional()?)
    }

    /// Files of the items `uids` that are not missing (present or online-only), or with
    /// `None` every online-only file of the library; sorted by item title, then path.
    /// What a download or "free up space" request works on (`cloud.rs`).
    pub fn cloud_files(&self, uids: Option<&[String]>) -> Result<Vec<CloudFileRow>> {
        let base = "SELECT i.uid, i.title, l.path, COALESCE(l.disk_path, l.path), l.size, l.state
             FROM locations l
             LEFT JOIN blobs b ON b.hash = l.hash
             JOIN items i ON i.id = COALESCE(b.item_id, l.item_id)
             WHERE l.state NOT IN ('missing', 'excluded')";
        let row = |r: &Row| {
            Ok(CloudFileRow {
                item_uid: r.get(0)?,
                item_title: r.get(1)?,
                path: r.get(2)?,
                disk_path: r.get(3)?,
                size: r.get(4)?,
                state: r.get(5)?,
            })
        };
        let conn = self.conn();
        let mut out = match uids {
            None => conn
                .prepare(&format!("{base} AND l.state = 'pending'"))?
                .query_map([], row)?
                .collect::<rusqlite::Result<Vec<_>>>()?,
            Some(uids) => {
                let mut stmt = conn.prepare_cached(&format!("{base} AND i.uid = ?1"))?;
                let mut out = Vec::new();
                for uid in uids {
                    for r in stmt.query_map([uid], row)? {
                        out.push(r?);
                    }
                }
                out
            }
        };
        out.sort_by(|a, b| {
            natural_cmp(&a.item_title, &b.item_title).then_with(|| a.path.cmp(&b.path))
        });
        out.dedup_by(|a, b| a.path == b.path);
        Ok(out)
    }

    /// Blobs present at more than one path, largest first.
    pub fn duplicates(&self) -> Result<Vec<DuplicateGroup>> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT l.hash, b.size, b.media_type, i.uid, i.title, l.path
             FROM locations l
             JOIN blobs b ON b.hash = l.hash
             LEFT JOIN items i ON i.id = b.item_id
             WHERE l.state = 'present' AND l.hash IN (
               SELECT hash FROM locations
               WHERE state = 'present' AND hash IS NOT NULL
               GROUP BY hash HAVING count(DISTINCT COALESCE(file_key, path)) > 1)
               AND NOT {}
             ORDER BY b.size DESC, l.hash, l.path",
            crate::bulk::SHARED_SQL
        ))?;
        let mut rows = stmt.query([])?;
        let mut groups: Vec<DuplicateGroup> = Vec::new();
        while let Some(r) = rows.next()? {
            let hash: ContentHash = r.get(0)?;
            let path: String = r.get(5)?;
            match groups.last_mut() {
                Some(group) if group.hash == hash => group.paths.push(path),
                _ => groups.push(DuplicateGroup {
                    hash,
                    size: r.get(1)?,
                    media_type: r.get(2)?,
                    item_uid: r.get(3)?,
                    item_title: r.get(4)?,
                    paths: vec![path],
                }),
            }
        }
        Ok(groups)
    }

    /// Catalog-wide counts.
    pub fn stats(&self) -> Result<Stats> {
        let conn = self.conn();
        let count = |sql: &str| -> Result<u64> {
            let n: i64 = conn.query_row(sql, [], |r| r.get(0))?;
            Ok(u64::try_from(n).unwrap_or(0))
        };
        Ok(Stats {
            items: count(concat!(
                "SELECT count(*) FROM items WHERE id NOT IN (",
                excluded_items_sql!(),
                ")"
            ))?,
            items_inbox: count(concat!(
                "SELECT count(*) FROM items WHERE status = 'inbox' AND id NOT IN (",
                excluded_items_sql!(),
                ")"
            ))?,
            blobs: count("SELECT count(*) FROM blobs")?,
            locations_present: count("SELECT count(*) FROM locations WHERE state = 'present'")?,
            locations_pending: count("SELECT count(*) FROM locations WHERE state = 'pending'")?,
            locations_missing: count("SELECT count(*) FROM locations WHERE state = 'missing'")?,
            total_bytes: count(
                "SELECT COALESCE(sum(size), 0) FROM locations WHERE state = 'present'",
            )?,
            unique_bytes: count(
                "SELECT COALESCE(sum(size), 0) FROM blobs WHERE hash IN
                   (SELECT hash FROM locations WHERE state = 'present')",
            )?,
            duplicate_groups: count(
                "SELECT count(*) FROM (SELECT l.hash FROM locations l JOIN blobs b ON b.hash = l.hash
                   WHERE state = 'present' AND NOT (b.role = 'extra' AND EXISTS (SELECT 1 FROM node_types WHERE id IN ('movie', 'show') AND hierarchical = 1))
                   GROUP BY l.hash HAVING count(DISTINCT COALESCE(file_key, path)) > 1)",
            )?,
        })
    }

    /// Resolve a full hash or a unique hex prefix (with or without `b3:`) to a known blob.
    pub fn resolve_hash(&self, prefix: &str) -> Result<ContentHash> {
        let (lo, hi) = ContentHash::prefix_range(prefix)
            .ok_or_else(|| Error::InvalidHash(prefix.to_owned()))?;
        let mut stmt = self
            .conn()
            .prepare_cached("SELECT hash FROM blobs WHERE hash BETWEEN ?1 AND ?2 LIMIT 2")?;
        let found = stmt
            .query_map(params![lo, hi], |r| r.get::<_, ContentHash>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        match found.as_slice() {
            [hash] => Ok(*hash),
            [] => Err(Error::HashNotFound(prefix.to_owned())),
            _ => Err(Error::AmbiguousHash(prefix.to_owned())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::refresh_fts;

    #[test]
    fn fts_query_quotes_words() {
        assert_eq!(
            fts_query("Spider-Man v2").unwrap(),
            "\"Spider\"* \"Man\"* \"v2\"*"
        );
        assert_eq!(fts_query("  \"*  "), None);
    }

    /// Items `(title, [(path, size, first_seen, state)])`; each path is its own blob
    /// unless two paths share a size (then they share content).
    /// `(path, size, first_seen, state)`.
    type File<'a> = (&'a str, u64, i64, &'a str);

    fn catalog(items: &[(&str, &[File<'_>])]) -> Catalog {
        let catalog = Catalog::open_in_memory().unwrap();
        let conn = catalog.conn();
        for (n, (title, files)) in items.iter().enumerate() {
            conn.execute(
                "INSERT INTO items(uid, title) VALUES (?1, ?2)",
                params![format!("u{n}"), title],
            )
            .unwrap();
            let id = conn.last_insert_rowid();
            for (path, size, seen, state) in *files {
                let mut hash = [0u8; 32];
                hash[..8].copy_from_slice(&size.to_le_bytes());
                let hash = ContentHash(hash);
                conn.execute(
                    "INSERT OR IGNORE INTO blobs(hash, size, media_type, item_id, first_seen)
                     VALUES (?1, ?2, 'application/pdf', ?3, ?4)",
                    params![hash, size, id, seen],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO locations(path, hash, size, mtime, state) VALUES (?1, ?2, ?3, 0, ?4)",
                    params![path, hash, size, state],
                )
                .unwrap();
            }
            refresh_fts(conn, [id]).unwrap();
        }
        catalog
    }

    fn titles(page: &ItemPage) -> Vec<&str> {
        page.items.iter().map(|i| i.title.as_str()).collect()
    }

    fn all_pages(catalog: &Catalog, filter: &ItemFilter, limit: usize) -> Vec<String> {
        let mut out = Vec::new();
        let mut after = None;
        loop {
            let page = catalog.items_query(filter, after.as_ref(), limit).unwrap();
            out.extend(page.items.iter().map(|i| i.title.clone()));
            match page.next {
                Some(next) => after = Some(next),
                None => return out,
            }
        }
    }

    #[test]
    fn rows_carry_aggregates() {
        let catalog = catalog(&[
            ("Saga v10", &[("a/Saga v10.cbz", 10, 5, "present")]),
            (
                "Saga v2",
                &[
                    ("a/Saga v2.cbz", 20, 3, "present"),
                    ("b/copy.cbz", 20, 3, "present"),
                ],
            ),
            ("Gone", &[("x/gone.pdf", 30, 9, "missing")]),
            ("Empty", &[]),
        ]);
        let page = catalog
            .items_query(&ItemFilter::default(), None, 10)
            .unwrap();
        assert_eq!(titles(&page), ["Empty", "Gone", "Saga v2", "Saga v10"]);
        let v2 = &page.items[2];
        assert_eq!((v2.file_count, v2.size, v2.added), (1, 20, 3));
        assert!(v2.has_duplicates && !v2.has_missing);
        assert!(page.items[1].has_missing);
        assert_eq!(page.items[0].file_count, 0);

        let list = |list| ItemFilter {
            list,
            ..ItemFilter::default()
        };
        let dups = catalog
            .items_query(&list(ItemList::Duplicates), None, 10)
            .unwrap();
        assert_eq!(titles(&dups), ["Saga v2"]);
        let missing = catalog
            .items_query(&list(ItemList::Missing), None, 10)
            .unwrap();
        assert_eq!(titles(&missing), ["Gone"]);
        assert_eq!(catalog.items_count(&list(ItemList::Inbox)).unwrap(), 4);
        assert_eq!(catalog.items_count(&list(ItemList::Unsorted)).unwrap(), 4);

        let loc = catalog.location_get("b/copy.cbz").unwrap().unwrap();
        assert_eq!(loc.item_uid.as_deref(), Some("u1"));
        assert_eq!(loc.disk_path, "b/copy.cbz");
        let nfd = "b/cope\u{301}.cbz";
        catalog
            .conn()
            .execute(
                "INSERT INTO locations(path, size, mtime, state, disk_path)
                 VALUES (?1, 1, 0, 'pending', ?2)",
                params!["b/cop\u{e9}.cbz", nfd],
            )
            .unwrap();
        // Exact lookup, NFC-normalized input, on-disk spelling returned.
        let loc = catalog.location_get(nfd).unwrap().unwrap();
        assert_eq!(loc.path, "b/cop\u{e9}.cbz");
        assert_eq!(loc.disk_path, nfd);
        assert!(catalog.location_get("b/cop").unwrap().is_none());
        assert!(catalog.location_get("nope").unwrap().is_none());
    }

    #[test]
    fn sorts_paginate_with_keysets() {
        let catalog = catalog(&[
            ("b v10", &[("1", 5, 1, "present")]),
            ("b v2", &[("2", 7, 2, "present")]),
            ("a", &[("3", 7, 2, "present"), ("4", 1, 2, "present")]),
            ("c", &[("5", 2, 9, "present")]),
        ]);
        let by = |sort| ItemFilter {
            sort,
            ..ItemFilter::default()
        };
        assert_eq!(
            all_pages(&catalog, &by(ItemSort::Title), 1),
            ["a", "b v2", "b v10", "c"]
        );
        assert_eq!(
            all_pages(&catalog, &by(ItemSort::Added), 1),
            ["c", "b v2", "a", "b v10"]
        );
        // Path "3" holds the content of "b v2" (same size = same hash), so "a" is 1 byte.
        assert_eq!(
            all_pages(&catalog, &by(ItemSort::Size), 1),
            ["b v2", "b v10", "c", "a"]
        );
        let title_cursor = catalog
            .items_query(&by(ItemSort::Title), None, 1)
            .unwrap()
            .next
            .unwrap();
        assert!(catalog
            .items_query(&by(ItemSort::Size), Some(&title_cursor), 1)
            .is_err());
    }

    #[test]
    fn search_finds_squashed_words() {
        let catalog = catalog(&[
            ("X-Men: Blue v01", &[("m/x.cbz", 1, 1, "present")]),
            ("Daredevil", &[("m/d.cbz", 2, 1, "present")]),
        ]);
        for query in ["xmen", "x-men", "X men", "XMen blue"] {
            let filter = ItemFilter {
                text: Some(query.into()),
                ..ItemFilter::default()
            };
            assert_eq!(
                titles(&catalog.items_query(&filter, None, 10).unwrap()),
                ["X-Men: Blue v01"],
                "{query}"
            );
        }
    }
}
