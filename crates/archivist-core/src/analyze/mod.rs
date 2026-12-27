//! Analysis (design §6): turn a scanned library into a proposed ontology and a
//! suggested place in the hierarchy for every item, ready for review.
//!
//! ```text
//! extract signals → group files into items → build evidence per item
//!   → resolve against the ontology (+ preset seed) → write proposed nodes + suggestions
//! ```
//!
//! Only items that are not yet decided (status `inbox`/`proposed`, not assigned) are
//! analyzed; accepted, user-assigned and filed items are left alone. Re-running is
//! cheap (content signals are cached by hash) and converges: user corrections are
//! stored as aliases and signals, and proposed nodes no suggestion uses any more are
//! pruned.
//!
//! **Seed vocabulary.** A preset's `seed` lists known names (game systems with their
//! editions, publishers, categories). Seeds are kept in memory as matching vocabulary
//! and are only written to the catalog (as `proposed` nodes, with their aliases) when
//! an item is actually suggested under them, so the visible ontology never contains
//! unused seed entries.

mod evidence;
pub(crate) use evidence::is_junk_folder;
mod group;
mod resolve;
pub(crate) mod video;
mod vocab;

pub use resolve::Reason;
pub(crate) use resolve::PROVIDER_PREFIX;

use crate::video::Shelf;
use crate::{
    catalog::Catalog,
    extract::{self, ExtractReport, Signal},
    hash::ContentHash,
    library::{OrganizeConfig, Schema},
    ontology::{self, PROPOSED},
    preset::SeedNode,
    Result,
};
use evidence::{DepthMap, ItemInput};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use vocab::{Status, Vocab};

/// Suggestions at or above this confidence count as confident (bulk-acceptable).
pub const HIGH_CONFIDENCE: f64 = 0.8;

/// Stage of a running analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisPhase {
    /// Reading embedded metadata; `done`/`total` count files.
    Extracting,
    /// Joining files into items.
    Grouping,
    /// Matching items against the ontology; `done`/`total` count items.
    Resolving,
    /// Writing proposed nodes and suggestions.
    Writing,
}

/// A progress update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnalysisProgress {
    pub phase: AnalysisPhase,
    pub done: u64,
    /// 0 when unknown.
    pub total: u64,
    pub current_path: Option<String>,
}

/// Receives analysis progress. Called from worker threads, hence `Sync`.
pub trait AnalysisSink: Sync {
    fn progress(&self, update: AnalysisProgress);
}

impl<F: Fn(AnalysisProgress) + Sync> AnalysisSink for F {
    fn progress(&self, update: AnalysisProgress) {
        self(update)
    }
}

impl AnalysisSink for crate::scan::NoProgress {
    fn progress(&self, _update: AnalysisProgress) {}
}

/// What an analysis did.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AnalyzeReport {
    pub extract: ExtractReport,
    /// Items merged into others by grouping (product files, alternative formats).
    pub joined: usize,
    /// Items analyzed.
    pub items: usize,
    /// Suggestions written.
    pub suggestions: usize,
    /// Suggestions with confidence ≥ [`HIGH_CONFIDENCE`].
    pub confident: usize,
    /// Items placed by themselves, no longer suggestions ([`OrganizeConfig::automatic`]).
    pub matched: usize,
    /// Proposed nodes added to the ontology.
    pub nodes_created: usize,
    /// Proposed nodes removed because nothing uses them any more.
    pub nodes_pruned: usize,
    /// Tags applied or dropped afterwards (`Library::analyze`, design §4.2).
    pub tags: crate::tags::TagSyncReport,
    /// The rounds stopped at [`MAX_ROUNDS`] before the result settled: analyzing
    /// again may still change suggestions (review C2).
    pub unsettled: bool,
    pub cancelled: bool,
}

/// A hierarchy level that is an ontology node type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LevelSpec {
    pub type_id: String,
    /// Marked `{level?}` in the template: items may skip it.
    pub optional: bool,
}

impl LevelSpec {
    /// Node levels of a schema: `levels`, minus a last level that names the item
    /// itself (TTRPG `product`, whose name is the item title, not a node).
    /// Tag levels (`schema.tag_levels`) are not node levels.
    pub fn from_schema(schema: &Schema) -> Vec<LevelSpec> {
        let mut levels = schema.node_levels();
        if levels.len() > 1 && levels.last().is_some_and(|l| *l == schema.item) {
            levels.pop();
        }
        levels
            .iter()
            .map(|level| LevelSpec {
                type_id: level.clone(),
                optional: schema.template.contains(&format!("{{{level}?")),
            })
            .collect()
    }

    /// Minimum similarity for a fuzzy match, `None` for exact-only levels.
    pub fn fuzzy_threshold(&self) -> Option<f64> {
        match self.type_id.as_str() {
            // "Rocky II" and "Rocky III", "Season 01" and "Season 02" are no typos.
            "edition" | crate::video::MOVIE | crate::video::SEASON => None,
            "category" => Some(0.86),
            _ => Some(0.88),
        }
    }
}

/// Whether the schema's item is a product made of several files (TTRPG).
pub(crate) fn product_items(schema: &Schema) -> bool {
    let levels = schema.node_levels();
    levels.last().is_some_and(|l| *l == schema.item) && levels.len() > 1
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Folder names that are hierarchy evidence (and hence not product folders).
fn is_classifier(vocab: &Vocab, name: &str) -> bool {
    !vocab.spot(name).is_empty() || (0..vocab.levels.len()).any(|l| {
        !vocab.find_anywhere(l, name).is_empty()
            || matches!(vocab.match_text(l, None, name), vocab::Match::Template(_, q) if q >= 1.0)
    })
}

/// Run a full analysis. Usually called through [`crate::Library::analyze`]. PDF details
/// need the PDF helper (`renderer`). Without `suggest` (organizing is off), files are
/// still grouped into items, but no places are suggested and any left are dropped.
#[allow(clippy::too_many_arguments)]
pub fn analyze(
    catalog: &mut Catalog,
    roots: &crate::folders::Roots,
    schema: &Schema,
    seed: &BTreeMap<String, Vec<SeedNode>>,
    renderer: Option<&crate::thumbs::RenderConfig>,
    organize: &OrganizeConfig,
    progress: &dyn AnalysisSink,
    cancel: &AtomicBool,
) -> Result<AnalyzeReport> {
    let mut report = AnalyzeReport {
        extract: extract::run(catalog, roots, renderer, progress, cancel)?,
        ..AnalyzeReport::default()
    };
    if report.extract.cancelled || cancel.load(Ordering::Relaxed) {
        report.cancelled = true;
        return Ok(report);
    }
    resolve_rounds(catalog, schema, seed, organize, progress, cancel, report)
}

/// Suggest again for every undecided item, from the signals already stored (nothing is
/// read from disk). Run after the user places an item: a place they created or
/// confirmed is known vocabulary now, so its siblings (`Black Cloak v02` after `v01`)
/// get a suggestion right away. Same results as a full analysis would give.
pub fn refresh(
    catalog: &mut Catalog,
    schema: &Schema,
    seed: &BTreeMap<String, Vec<SeedNode>>,
    organize: &OrganizeConfig,
    cancel: &AtomicBool,
) -> Result<AnalyzeReport> {
    resolve_rounds(
        catalog,
        schema,
        seed,
        organize,
        &crate::scan::NoProgress,
        cancel,
        AnalyzeReport::default(),
    )
}

/// The group → resolve → write rounds of an analysis, after extraction.
fn resolve_rounds(
    catalog: &mut Catalog,
    schema: &Schema,
    seed: &BTreeMap<String, Vec<SeedNode>>,
    organize: &OrganizeConfig,
    progress: &dyn AnalysisSink,
    cancel: &AtomicBool,
    mut report: AnalyzeReport,
) -> Result<AnalyzeReport> {
    let levels = LevelSpec::from_schema(schema);
    let products = product_items(schema);

    // Group, resolve and write until the result no longer changes (review C2): nodes
    // proposed in one round are folder evidence and grouping vocabulary in the next,
    // exactly as they would be in the next analysis, so analyzing twice in a row gives
    // identical results. Everything happens in one transaction; a cancelled run
    // writes nothing (grouping included).
    let tx = catalog.conn_mut().transaction()?;
    ontology::renormalize_aliases(&tx)?;
    let proposed_before: HashSet<i64> = tx
        .prepare("SELECT id FROM nodes WHERE status = 'proposed'")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let max_node_before: i64 =
        tx.query_row("SELECT COALESCE(max(id), 0) FROM nodes", [], |r| r.get(0))?;
    let mut rounds = 0;
    let known = loop {
        rounds += 1;
        let Some(round) = analyze_round(&tx, &levels, products, seed, organize, progress, cancel)?
        else {
            report.cancelled = true;
            return Ok(report);
        };
        report.joined += round.joined;
        report.items = round.items;
        report.suggestions = round.suggestions;
        report.confident = round.confident;
        if round.joined == 0 && round.created == 0 && round.pruned == 0 {
            break round.known;
        }
        if rounds >= MAX_ROUNDS {
            // Committed as it is, but said (review C2): analyzing again may change it.
            tracing::warn!(rounds, "analysis did not settle");
            report.unsettled = true;
            break round.known;
        }
    };
    let mut confirmed = false;
    if organize.automatic {
        for item in known {
            let (accepted, new) = crate::review::accept_in(&tx, item, crate::review::AUTOMATIC)?;
            report.matched += usize::from(accepted);
            confirmed |= new;
        }
        report.suggestions -= report.matched;
        report.confident -= report.matched;
    }
    report.nodes_created = tx.query_row(
        "SELECT count(*) FROM nodes WHERE id > ?1 AND status = 'proposed'",
        [max_node_before],
        |r| r.get(0),
    )?;
    let mut still = tx.prepare("SELECT 1 FROM nodes WHERE id = ?1")?;
    let mut pruned = 0;
    for id in &proposed_before {
        if !still.exists([id])? {
            pruned += 1;
        }
    }
    drop(still);
    report.nodes_pruned = pruned;
    if report.nodes_created > 0 || report.nodes_pruned > 0 || confirmed {
        ontology::bump_rev(&tx)?;
    }
    tx.commit()?;
    // A scan and its analysis are where the catalog grows: the planner's statistics
    // follow (see `Catalog::optimize`).
    catalog.optimize()?;
    Ok(report)
}

/// Most group → resolve → write rounds of one analysis.
const MAX_ROUNDS: usize = 4;

/// Group the files of a video library read so far, as [`analyze`] will: while a long scan
/// runs, subtitles and pictures are not listed as items of their own.
pub(crate) fn group_videos(tx: &Connection, shelf: Shelf) -> Result<()> {
    for files in load_files(tx)?.values() {
        for group in &video::plan(files, shelf, &AtomicBool::new(false)) {
            apply_group(tx, files, group)?;
        }
    }
    name_videos(tx, shelf, &AtomicBool::new(false))
}

/// What one round of [`analyze`] did.
struct Round {
    joined: usize,
    items: usize,
    suggestions: usize,
    confident: usize,
    /// Items whose match needs no review.
    known: Vec<i64>,
    created: usize,
    pruned: usize,
}

/// One round: group files into items, build evidence, resolve, write proposed nodes
/// and suggestions, prune unused proposed nodes. `None` when cancelled.
fn analyze_round(
    tx: &Connection,
    levels: &[LevelSpec],
    products: bool,
    seed: &BTreeMap<String, Vec<SeedNode>>,
    organize: &OrganizeConfig,
    progress: &dyn AnalysisSink,
    cancel: &AtomicBool,
) -> Result<Option<Round>> {
    let mut round = Round {
        joined: 0,
        items: 0,
        suggestions: 0,
        confident: 0,
        known: Vec::new(),
        created: 0,
        pruned: 0,
    };
    // Group files into items.
    progress.progress(AnalysisProgress {
        phase: AnalysisPhase::Grouping,
        done: 0,
        total: 0,
        current_path: None,
    });
    let vocab = Vocab::load(tx, levels.to_vec(), seed)?;
    // Each folder of the library is grouped on its own, as if it were the library folder:
    // its name is no evidence, and files in two folders never make one item by their place.
    let folders = load_files(tx)?;
    let dirs: HashMap<&str, group::DirIndex> = folders
        .iter()
        .map(|(prefix, files)| {
            let index = group::DirIndex::new(files.iter().map(|f| f.path.as_str()));
            (prefix.as_str(), index)
        })
        .collect();
    let classifier = |name: &str| is_classifier(&vocab, name);
    let shelf = Shelf::of(levels.iter().map(|l| l.type_id.as_str()));
    for (prefix, files) in &folders {
        let groups = match shelf {
            Some(shelf) => video::plan(files, shelf, cancel),
            None => group::plan(files, &dirs[prefix.as_str()], products, &classifier),
        };
        for (i, g) in groups.iter().enumerate() {
            if i % 256 == 0 && cancel.load(Ordering::Relaxed) {
                return Ok(None);
            }
            round.joined += apply_group(tx, files, g)?;
        }
    }
    crate::attach::prune(tx)?;
    if let Some(shelf) = shelf {
        name_videos(tx, shelf, cancel)?;
    }
    drop(vocab);
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }

    // Evidence per item.
    let mut vocab = Vocab::load(tx, levels.to_vec(), seed)?;
    // Items in a folder left as it is get no place and wait nowhere: `kept`.
    let (kept, items): (Vec<ItemRow>, Vec<ItemRow>) = load_items(tx)?
        .into_iter()
        .partition(|item| organize.keeps(&crate::folders::join(&item.prefix, &item.path)));
    for item in &kept {
        tx.prepare_cached("DELETE FROM suggestions WHERE item_id = ?1")?
            .execute([item.id])?;
        tx.prepare_cached("UPDATE items SET status = 'kept' WHERE id = ?1")?
            .execute([item.id])?;
    }
    let mut signals = load_signals(tx, items.iter().filter_map(|i| i.hash).collect())?;
    if shelf.is_some() {
        add_nfo_signals(tx, &items, &mut signals)?;
    }
    let placeholder_signals = load_placeholder_signals(tx, &items)?;
    let product_dirs: Vec<Option<String>> = items
        .iter()
        .map(|item| {
            if products && !item.folder {
                dirs.get(item.prefix.as_str())?
                    .product_dir_of(&item.path, &|n| is_classifier(&vocab, n))
                    .map(|(dir, _)| dir)
            } else {
                None
            }
        })
        .collect();
    let depth = depth_map(&vocab, &items, &product_dirs);
    let empty = Vec::new();
    let folder_signals: HashMap<i64, Vec<Signal>> = items
        .iter()
        .filter(|item| item.folder)
        .map(|item| {
            let own = item.hash.and_then(|h| signals.get(&h)).unwrap_or(&empty);
            (item.id, folder_signals(&item.path, own))
        })
        .collect();
    let mut evidence: Vec<evidence::Evidence> = items
        .iter()
        .zip(&product_dirs)
        .map(|(item, product_dir)| {
            let signals = match (folder_signals.get(&item.id), item.hash) {
                (Some(folder), _) => folder,
                (None, Some(hash)) => signals.get(&hash).unwrap_or(&empty),
                (None, None) => placeholder_signals.get(&item.id).unwrap_or(&empty),
            };
            let input = ItemInput {
                item_id: item.id,
                path: &item.path,
                signals,
                product_dir: product_dir.as_deref(),
                products,
            };
            match shelf {
                Some(shelf) => video::build(&vocab, shelf, &input),
                None => evidence::build(&vocab, &depth, &input),
            }
        })
        .collect();
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    // Strong evidence first, so its nodes exist when weaker items are matched.
    evidence.sort_by(|a, b| {
        b.strength
            .total_cmp(&a.strength)
            .then(a.item_id.cmp(&b.item_id))
    });

    // Resolve.
    let total = evidence.len() as u64;
    let mut outcomes = Vec::with_capacity(evidence.len());
    for (i, ev) in evidence.iter().enumerate() {
        if i % 256 == 0 {
            if cancel.load(Ordering::Relaxed) {
                return Ok(None);
            }
            progress.progress(AnalysisProgress {
                phase: AnalysisPhase::Resolving,
                done: i as u64,
                total,
                current_path: None,
            });
        }
        outcomes.push(resolve::resolve(&mut vocab, ev));
    }

    // Write.
    progress.progress(AnalysisProgress {
        phase: AnalysisPhase::Writing,
        done: 0,
        total,
        current_path: None,
    });
    let now = unix_now();
    for (i, outcome) in outcomes.iter().enumerate() {
        // The round's transaction is rolled back on a cancel, so stopping here is safe.
        if i % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        if outcome.rejected {
            // Never suggest a rejected path again; the item stays in the inbox.
            tx.prepare_cached("DELETE FROM suggestions WHERE item_id = ?1")?
                .execute([outcome.item_id])?;
            tx.prepare_cached(
                "UPDATE items SET status = 'inbox' WHERE id = ?1 AND status IN ('proposed', 'kept')",
            )?
            .execute([outcome.item_id])?;
            continue;
        }
        let mut place: Vec<i64> = Vec::new();
        if let Some(&last) = outcome.path.last() {
            match write_nodes(tx, &mut vocab, last) {
                Ok(created) => round.created += created,
                Err(crate::Error::Conflict(message)) => {
                    // One odd name must not stop the whole analysis (review C17): this
                    // item simply gets no suggestion this time.
                    tracing::warn!(item = outcome.item_id, %message, "suggestion skipped");
                    tx.prepare_cached("DELETE FROM suggestions WHERE item_id = ?1")?
                        .execute([outcome.item_id])?;
                    tx.prepare_cached(
                        "UPDATE items SET status = 'inbox' WHERE id = ?1 AND status IN ('proposed', 'kept')",
                    )?
                    .execute([outcome.item_id])?;
                    continue;
                }
                Err(e) => return Err(e),
            }
            place = outcome
                .path
                .iter()
                .filter_map(|&n| vocab.nodes[n].db)
                .collect();
        }
        let reasons = serde_json::to_string(&outcome.reasons).unwrap_or_else(|_| "[]".into());
        let fields = serde_json::to_string(&outcome.fields).unwrap_or_else(|_| "{}".into());
        tx.prepare_cached(
            "INSERT INTO suggestions(item_id, fields, confidence, reasons, created, missing)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(item_id) DO UPDATE SET
               fields = excluded.fields, confidence = excluded.confidence,
               reasons = excluded.reasons, created = excluded.created,
               missing = excluded.missing",
        )?
        .execute(params![
            outcome.item_id,
            fields,
            outcome.confidence,
            reasons,
            now,
            outcome.missing
        ])?;
        ontology::set_suggestion_path(tx, outcome.item_id, &place)?;
        let has_place = !place.is_empty();
        // Only a suggestion with a place makes an item `proposed` (review C3); the
        // others keep their pre-filled fields but stay in the inbox.
        tx.prepare_cached(
            "UPDATE items SET status = CASE WHEN ?2 THEN 'proposed' ELSE 'inbox' END
             WHERE id = ?1 AND status IN ('inbox', 'proposed', 'kept')",
        )?
        .execute(params![outcome.item_id, has_place])?;
        round.suggestions += 1;
        if outcome.confidence >= HIGH_CONFIDENCE && outcome.missing.is_none() && has_place {
            round.confident += 1;
            if outcome.known {
                round.known.push(outcome.item_id);
            }
        }
    }
    round.items = outcomes.len();
    // Undecided items analysis no longer sees (no file present, none online) keep no
    // suggestion and no `proposed` status (review C33).
    let analyzed: HashSet<i64> = outcomes.iter().map(|o| o.item_id).collect();
    drop_suggestions_except(tx, &analyzed)?;
    round.pruned = prune_proposed(tx)?;
    Ok(Some(round))
}

/// Drop the suggestion of every undecided item not in `keep`, and put it back in the
/// inbox.
fn drop_suggestions_except(tx: &Connection, keep: &HashSet<i64>) -> Result<()> {
    let stale: Vec<i64> = tx
        .prepare(
            "SELECT i.id FROM items i JOIN suggestions s ON s.item_id = i.id
             WHERE i.status IN ('inbox', 'proposed') AND i.assigned_by IS NULL",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?
        .into_iter()
        .filter(|id| !keep.contains(id))
        .collect();
    for id in stale {
        tx.prepare_cached("DELETE FROM suggestions WHERE item_id = ?1")?
            .execute([id])?;
        tx.prepare_cached("UPDATE items SET status = 'inbox' WHERE id = ?1")?
            .execute([id])?;
    }
    Ok(())
}

/// Write the nodes on the way to `last` that are not in the catalog yet: a value the
/// catalog has by that name (under another parent: values are flat) is reused, others
/// are created as proposed. All or nothing: on an error the nodes written so far are
/// rolled back and forgotten again. Returns how many values were created.
fn write_nodes(tx: &Connection, vocab: &mut Vocab, last: usize) -> Result<usize> {
    let chain = vocab.unsaved_in_order(last);
    if chain.is_empty() {
        return Ok(0);
    }
    tx.execute_batch("SAVEPOINT write_nodes")?;
    let mut written = Vec::new();
    let mut created = 0;
    let result = (|| -> Result<()> {
        for &index in &chain {
            let node = &vocab.nodes[index];
            let type_id = &vocab.levels[node.level].type_id;
            let existing = ontology::find_value(tx, type_id, &node.name)?;
            let id = match existing {
                Some(id) => id,
                None => {
                    created += 1;
                    ontology::insert_node(tx, type_id, &node.name, PROPOSED)?
                }
            };
            for alias in &node.new_aliases {
                ontology::add_alias(tx, id, alias)?;
            }
            vocab.nodes[index].db = Some(id);
            written.push((index, vocab.nodes[index].status));
            if existing.is_none() {
                vocab.nodes[index].status = Status::Proposed;
            }
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            tx.execute_batch("RELEASE write_nodes")?;
            Ok(created)
        }
        Err(e) => {
            tx.execute_batch("ROLLBACK TO write_nodes; RELEASE write_nodes")?;
            for (index, status) in written {
                vocab.nodes[index].db = None;
                vocab.nodes[index].status = status;
            }
            Err(e)
        }
    }
}

/// Delete proposed values that no place, suggestion or tag uses.
pub(crate) fn prune_proposed(conn: &Connection) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM nodes WHERE status = 'proposed'
           AND id NOT IN (SELECT node_id FROM suggestion_nodes)
           AND id NOT IN (SELECT node_id FROM item_tags)
           AND id NOT IN (SELECT node_id FROM tag_rules)",
        [],
    )?)
}

/// The present files by the folder of the library they are in (its prefix, `""` first, see
/// [`crate::folders`]), with their paths inside it.
fn load_files(conn: &Connection) -> Result<BTreeMap<String, Vec<group::FileRef>>> {
    let mut stmt = conn.prepare(
        "SELECT b.hash, min(l.path),
                i.grouping = 'auto' AND i.status IN ('inbox', 'proposed', 'kept') AND i.assigned_by IS NULL,
                i.grouping = 'auto',
                b.item_id
         FROM blobs b
         JOIN locations l ON l.hash = b.hash AND l.state = 'present'
         LEFT JOIN items i ON i.id = b.item_id
         GROUP BY b.hash
         ORDER BY min(l.path)",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(group::FileRef {
            hash: r.get(0)?,
            path: r.get(1)?,
            groupable: r.get::<_, Option<bool>>(2)?.unwrap_or(false),
            attachable: r.get::<_, Option<bool>>(3)?.unwrap_or(false),
            item: r.get(4)?,
        })
    })?;
    let mut folders: BTreeMap<String, Vec<group::FileRef>> = BTreeMap::new();
    for row in rows {
        let mut file = row?;
        let (prefix, inside) = crate::folders::split(&file.path);
        let (prefix, inside) = (prefix.to_owned(), inside.to_owned());
        file.path = inside;
        folders.entry(prefix).or_default().push(file);
    }
    Ok(folders)
}

/// Join the members of a planned group into the main file's item. When that item is
/// already decided (accepted or filed) but auto-grouped, undecided files are still
/// attached to it, leaving its assignment and preferred file alone, and review shows
/// them as added, with an undo (review C9). Items grouped by hand (`grouping = 'user'`)
/// are never changed: their late files are offered in review instead.
///
/// A group with an anchor joins into the anchor's item instead of the main file's (a
/// folder of images that is one item already). An undecided folder of images is
/// named after its folder, unless its title is no longer the one a file name gave it.
fn apply_group(conn: &Connection, files: &[group::FileRef], g: &group::Group) -> Result<usize> {
    if let Some(product) = g.part_of {
        return apply_part(conn, files, g, Some(product));
    }
    if g.take_out {
        return apply_part(conn, files, g, None);
    }
    let Some(&(main, _)) = g.members.first() else {
        return Ok(0);
    };
    let main_file = &files[main];
    let anchor_file = &files[g.anchor.unwrap_or(main)];
    // The item each blob belongs to now: an earlier group of this round may have
    // joined it elsewhere already (review C18).
    let mut current = conn.prepare_cached("SELECT item_id FROM blobs WHERE hash = ?1")?;
    let mut item_of = |hash: &ContentHash| -> Result<Option<i64>> {
        Ok(current
            .query_row([hash], |r| r.get::<_, Option<i64>>(0))
            .optional()?
            .flatten())
    };
    let Some(target) = item_of(&anchor_file.hash)? else {
        return Ok(0);
    };
    let attach_only = !anchor_file.groupable;
    let offer_only = !anchor_file.groupable && !anchor_file.attachable;
    let mut roles: HashMap<ContentHash, &str> = HashMap::new();
    let mut sources: Vec<i64> = Vec::new();
    for &(index, role) in &g.members {
        let file = &files[index];
        if !file.groupable {
            continue;
        }
        // A decided item keeps its main file: a late image is one more page.
        let role = if attach_only && g.anchor.is_some() && role == "main" {
            group::PAGE
        } else {
            role
        };
        roles.insert(file.hash, role);
        if let Some(item) = item_of(&file.hash)?.filter(|&i| i != target) {
            if offer_only {
                crate::attach::record_offered(conn, file.hash, target, role)?;
            } else if attach_only {
                // Every file of the joining item is added (an undecided item may
                // hold more than this one).
                let mut hashes =
                    conn.prepare_cached("SELECT hash FROM blobs WHERE item_id = ?1")?;
                for hash in hashes.query_map([item], |r| r.get::<_, ContentHash>(0))? {
                    let hash = hash?;
                    let role = roles.get(&hash).copied().unwrap_or("extra");
                    crate::attach::record_added(conn, hash, target, role)?;
                }
            }
            if !sources.contains(&item) {
                sources.push(item);
            }
        }
    }
    drop(current);
    if sources.is_empty() || offer_only {
        return Ok(0);
    }
    // A decided item keeps its preferred file; one without any gets the main file.
    let has_preferred: bool = conn.query_row(
        "SELECT count(*) > 0 FROM blobs WHERE item_id = ?1 AND preferred = 1",
        [target],
        |r| r.get(0),
    )?;
    let main_hash = (!attach_only || !has_preferred).then_some(main_file.hash);
    crate::review::join_items(conn, target, &sources, &roles, main_hash)?;
    if g.images && !attach_only {
        let dir = main_file.path.rsplit_once('/').map_or("", |(dir, _)| dir);
        name_after_folder(conn, target, dir)?;
    }
    Ok(sources.len())
}

/// A part of a product (a map, tokens, a handout; [`group::is_part`]) is an item of its
/// own, linked to the product's item (`items.part_of`). A part an earlier analysis put
/// into its undecided product's item is taken out again into a new item; its other
/// files (the pictures of its folder) join that item. Decided items keep their files.
/// Without a product: a movie or episode taken out of an item that holds another one.
/// Returns how many files moved.
fn apply_part(
    conn: &Connection,
    files: &[group::FileRef],
    g: &group::Group,
    product: Option<usize>,
) -> Result<usize> {
    let Some(&(main_index, _)) = g.members.first() else {
        return Ok(0);
    };
    let main = &files[main_index];
    let item_of = |hash: &ContentHash| -> Result<Option<i64>> {
        Ok(conn
            .prepare_cached("SELECT item_id FROM blobs WHERE hash = ?1")?
            .query_row([hash], |r| r.get::<_, Option<i64>>(0))
            .optional()?
            .flatten())
    };
    let Some(mut target) = item_of(&main.hash)? else {
        return Ok(0);
    };
    let members: HashSet<ContentHash> = g.members.iter().map(|(i, _)| files[*i].hash).collect();
    let holds_others = |item: i64| -> Result<bool> {
        let hashes: Vec<ContentHash> = conn
            .prepare_cached("SELECT hash FROM blobs WHERE item_id = ?1")?
            .query_map([item], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(hashes.iter().any(|h| !members.contains(h)))
    };
    let mut moved = 0;
    if main.groupable && holds_others(target)? {
        let title = if g.images {
            group::folder_title(main.path.rsplit_once('/').map_or("", |(dir, _)| dir))
        } else {
            crate::scan::title_from_path(&main.path)
        };
        conn.execute(
            "INSERT INTO items(uid, title) VALUES (?1, ?2)",
            params![uuid::Uuid::new_v4().to_string(), title],
        )?;
        target = conn.last_insert_rowid();
    }
    let mut left: Vec<i64> = Vec::new();
    for &(index, role) in &g.members {
        let file = &files[index];
        let Some(current) = item_of(&file.hash)? else {
            continue;
        };
        if current == target || !file.groupable {
            continue;
        }
        if index == main_index {
            conn.execute(
                "UPDATE blobs SET preferred = 0 WHERE item_id = ?1",
                [target],
            )?;
        }
        conn.execute(
            "UPDATE blobs SET item_id = ?2, role = ?3, preferred = ?4 WHERE hash = ?1",
            params![file.hash, target, role, index == main_index],
        )?;
        moved += 1;
        if !left.contains(&current) {
            left.push(current);
        }
    }
    for item in left {
        let empty = !conn
            .prepare_cached("SELECT 1 FROM blobs WHERE item_id = ?1")?
            .exists([item])?
            && !conn
                .prepare_cached("SELECT 1 FROM locations WHERE item_id = ?1")?
                .exists([item])?;
        if empty {
            // Its files all went into the part: it is the part now.
            conn.execute(
                "INSERT INTO item_redirects(old_uid, new_uid)
                 SELECT s.uid, t.uid FROM items s, items t WHERE s.id = ?1 AND t.id = ?2
                 ON CONFLICT(old_uid) DO UPDATE SET new_uid = excluded.new_uid",
                params![item, target],
            )?;
            conn.execute("DELETE FROM items_fts WHERE rowid = ?1", [item])?;
            conn.execute("DELETE FROM items WHERE id = ?1", [item])?;
        } else {
            // The product keeps a preferred file of its own.
            conn.execute(
                "UPDATE blobs SET preferred = 1 WHERE hash = (
                   SELECT hash FROM blobs WHERE item_id = ?1
                   ORDER BY role = 'main' DESC, hash LIMIT 1)
                 AND NOT EXISTS (SELECT 1 FROM blobs WHERE item_id = ?1 AND preferred = 1)",
                [item],
            )?;
            if product.is_none() {
                reset_left(conn, item)?;
            }
            crate::catalog::refresh_fts(conn, [item])?;
        }
    }
    if moved > 0 {
        crate::catalog::refresh_fts(conn, [target])?;
    }
    if g.images && main.groupable {
        let dir = main.path.rsplit_once('/').map_or("", |(dir, _)| dir);
        name_after_folder(conn, target, dir)?;
    }
    // Linked to the product's item (whatever item that is now).
    let product_item = match product {
        Some(product) => item_of(&files[product].hash)?,
        None => None,
    };
    if let Some(product_item) = product_item.filter(|&p| p != target) {
        conn.execute(
            "UPDATE items SET part_of = ?2 WHERE id = ?1 AND part_of IS NOT ?2",
            params![target, product_item],
        )?;
    }
    Ok(moved)
}

/// The item another movie or episode was taken out of: its preferred file is its main
/// file, and it is named after that again (its title came from the wrong grouping).
fn reset_left(conn: &Connection, item: i64) -> Result<()> {
    conn.execute(
        "UPDATE blobs SET role = 'main' WHERE item_id = ?1 AND preferred = 1
         AND NOT EXISTS (SELECT 1 FROM blobs WHERE item_id = ?1 AND role = 'main')",
        [item],
    )?;
    let path: Option<String> = conn.query_row(
        "SELECT min(l.path) FROM blobs b JOIN locations l ON l.hash = b.hash
             WHERE b.item_id = ?1 AND b.preferred = 1 AND l.state = 'present'",
        [item],
        |r| r.get(0),
    )?;
    if let Some(path) = path {
        conn.execute(
            "UPDATE items SET title = ?2 WHERE id = ?1",
            params![item, crate::scan::title_from_path(&path)],
        )?;
    }
    Ok(())
}

/// Title the undecided item `item` after its folder `dir`, unless its title is not one
/// a file name gave it (the user's own, or one a suggestion they took back left).
fn name_after_folder(conn: &Connection, item: i64, dir: &str) -> Result<()> {
    let title: String = conn.query_row("SELECT title FROM items WHERE id = ?1", [item], |r| {
        r.get(0)
    })?;
    let folder = group::folder_title(dir);
    if title == folder {
        return Ok(());
    }
    let paths: Vec<String> = conn
        .prepare_cached(
            "SELECT l.path FROM locations l JOIN blobs b ON b.hash = l.hash WHERE b.item_id = ?1",
        )?
        .query_map([item], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if paths
        .iter()
        .any(|path| crate::scan::title_from_path(path) == title)
    {
        conn.execute(
            "UPDATE items SET title = ?2 WHERE id = ?1",
            params![item, folder],
        )?;
        crate::catalog::refresh_fts(conn, [item])?;
    }
    Ok(())
}

/// Title the undecided videos after the movie or episode their path (or `.nfo`) names,
/// `Inception` instead of `Inception 2010 1080p BluRay x264-GRP`, also when organizing is
/// off. Also over a title an earlier version read from the path. One someone chose (it is
/// among the item's fields too: the user's, the assistant's, an accepted suggestion's)
/// stays.
/// Stops early when `cancel` is set (the caller rolls back).
fn name_videos(conn: &Connection, shelf: Shelf, cancel: &AtomicBool) -> Result<()> {
    let mut rename = conn.prepare_cached("UPDATE items SET title = ?2 WHERE id = ?1")?;
    let mut current = conn.prepare_cached(
        "SELECT title, json_valid(fields) AND json_extract(fields, '$.title') IS NOT NULL
         FROM items WHERE id = ?1",
    )?;
    let mut best = conn.prepare_cached(
        "SELECT s.value FROM signals s JOIN blobs b ON b.hash = s.hash
         WHERE b.item_id = ?1 AND s.key = ?2 AND (s.source = 'nfo' OR s.source LIKE 'provider:%')
         ORDER BY s.source = 'nfo' DESC, s.confidence DESC LIMIT 1",
    )?;
    let mut renamed = Vec::new();
    for (i, item) in load_items(conn)?.into_iter().enumerate() {
        if i % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        if !crate::video::is_video(&item.path) {
            continue;
        }
        let Some(from_path) = crate::video::title(shelf, &item.path) else {
            continue;
        };
        let (title, chosen): (String, bool) =
            current.query_row([item.id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if chosen && title != from_path && title != crate::scan::title_from_path(&item.path) {
            continue;
        }
        let mut known = |key: &str| -> Result<Option<String>> {
            Ok(best
                .query_row(params![item.id, key], |r| r.get(0))
                .optional()?)
        };
        let better = match shelf {
            Shelf::Movies if !crate::video::is_extra(&item.path) => known("title")?,
            Shelf::Movies => None,
            Shelf::Shows => {
                let key = known("title")?;
                let key = if key.is_none() {
                    known("episode_title")?
                } else {
                    key
                };
                key.and_then(|name| {
                    let e = crate::video::episode(&item.path)?;
                    let code = e.code()?;
                    Some(crate::video::episode_title(
                        e.show()?,
                        Some(&code),
                        Some(&name),
                    ))
                })
            }
        };
        let better = better.unwrap_or(from_path);
        if better != title {
            rename.execute(params![item.id, better])?;
            renamed.push(item.id);
        }
    }
    crate::catalog::refresh_fts(conn, renamed)
}

/// Add what the `.nfo` files of each item say to its main file's signals.
fn add_nfo_signals(
    conn: &Connection,
    items: &[ItemRow],
    signals: &mut HashMap<ContentHash, Vec<Signal>>,
) -> Result<()> {
    let mains: HashMap<i64, ContentHash> =
        items.iter().filter_map(|i| Some((i.id, i.hash?))).collect();
    let mut stmt = conn.prepare_cached(
        "SELECT b.item_id, b.hash, s.key, s.value, s.confidence
         FROM signals s JOIN blobs b ON b.hash = s.hash
         WHERE s.source = 'nfo' AND b.item_id IS NOT NULL ORDER BY s.rowid",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let (Some(&main), hash) = (mains.get(&r.get(0)?), r.get::<_, ContentHash>(1)?) else {
            continue;
        };
        if hash != main {
            let signal = Signal::new(
                extract::SOURCE_NFO,
                &r.get::<_, String>(2)?,
                &r.get::<_, String>(3)?,
                r.get(4)?,
            );
            signals.entry(main).or_default().push(signal);
        }
    }
    Ok(())
}

struct ItemRow {
    id: i64,
    /// `None` for a placeholder item (an online-only file never read): its evidence is
    /// its path and file name only.
    hash: Option<ContentHash>,
    /// The folder of the library it is in (its prefix, see [`crate::folders`]).
    prefix: String,
    /// The main file's path in it; for a folder of images, the folder's: the folder is the
    /// item's own name, as a file name is for other items.
    path: String,
    /// A folder of images (it has `page` files).
    folder: bool,
}

fn split_folder(path: String) -> (String, String) {
    let (prefix, inside) = crate::folders::split(&path);
    (prefix.to_owned(), inside.to_owned())
}

/// Undecided items with their main blob's first present path, then undecided items
/// with nothing present but an online-only file never read (placeholder items) with
/// that file's path.
fn load_items(conn: &Connection) -> Result<Vec<ItemRow>> {
    let mut stmt = conn.prepare(
        "SELECT i.id, b.hash, min(l.path),
                EXISTS (SELECT 1 FROM blobs p WHERE p.item_id = i.id AND p.role = 'page')
         FROM items i
         JOIN blobs b ON b.item_id = i.id
         JOIN locations l ON l.hash = b.hash AND l.state = 'present'
         WHERE i.status IN ('inbox', 'proposed', 'kept') AND i.assigned_by IS NULL
         GROUP BY i.id, b.hash
         ORDER BY i.id, b.preferred DESC, b.role = 'main' DESC, min(l.path)",
    )?;
    let mut items: Vec<ItemRow> = Vec::new();
    let rows = stmt.query_map([], |r| {
        let (prefix, path) = split_folder(r.get(2)?);
        Ok(ItemRow {
            id: r.get(0)?,
            hash: r.get(1)?,
            prefix,
            path,
            folder: r.get(3)?,
        })
    })?;
    for row in rows {
        let mut row = row?;
        if items.last().is_some_and(|last| last.id == row.id) {
            continue;
        }
        if row.folder {
            match row.path.rsplit_once('/') {
                Some((dir, _)) => row.path = dir.to_owned(),
                None => row.folder = false,
            }
        }
        items.push(row);
    }
    drop(stmt);
    let seen: HashSet<i64> = items.iter().map(|i| i.id).collect();
    let mut stmt = conn.prepare(
        "SELECT i.id, min(l.path)
         FROM items i
         JOIN locations l ON l.item_id = i.id AND l.state = 'pending'
         WHERE i.status IN ('inbox', 'proposed', 'kept') AND i.assigned_by IS NULL
         GROUP BY i.id
         ORDER BY i.id",
    )?;
    let rows = stmt.query_map([], |r| {
        let (prefix, path) = split_folder(r.get(1)?);
        Ok(ItemRow {
            id: r.get(0)?,
            hash: None,
            prefix,
            path,
            folder: false,
        })
    })?;
    for row in rows {
        let row = row?;
        if !seen.contains(&row.id) {
            items.push(row);
        }
    }
    Ok(items)
}

/// Signals of a folder of images at `dir`: the folder's name read like a file name
/// (`Saga v01` is series Saga, volume 1) and its parent folders, instead of the main
/// image's own name (`cover.jpg` says nothing), plus the main image's other signals
/// (the user's decisions, a provider's answers).
fn folder_signals(dir: &str, own: &[Signal]) -> Vec<Signal> {
    // A made-up extension, so a dot in the folder's name is never taken for one.
    let mut out = extract::path_signals(&format!("{dir}.dir"));
    out.extend(
        own.iter()
            .filter(|s| s.source != extract::SOURCE_FILENAME && s.source != extract::SOURCE_PATH)
            .cloned(),
    );
    out
}

/// Evidence of placeholder items, which have no content to keep signals on: the
/// signals of their path and file name (computed, never stored) and the user's
/// decisions kept in `placeholder_signals`.
fn load_placeholder_signals(
    conn: &Connection,
    items: &[ItemRow],
) -> Result<HashMap<i64, Vec<Signal>>> {
    let mut user = conn.prepare_cached(
        "SELECT key, value FROM placeholder_signals WHERE item_id = ?1 ORDER BY rowid",
    )?;
    let mut out = HashMap::new();
    for item in items.iter().filter(|i| i.hash.is_none()) {
        let mut signals = extract::path_signals(&item.path);
        for row in user.query_map([item.id], |r| {
            Ok(Signal::new(
                extract::SOURCE_USER,
                &r.get::<_, String>(0)?,
                &r.get::<_, String>(1)?,
                1.0,
            ))
        })? {
            signals.push(row?);
        }
        out.insert(item.id, signals);
    }
    Ok(out)
}

fn load_signals(
    conn: &Connection,
    wanted: HashSet<ContentHash>,
) -> Result<HashMap<ContentHash, Vec<Signal>>> {
    let mut out: HashMap<ContentHash, Vec<Signal>> = HashMap::new();
    let mut stmt = conn.prepare("SELECT hash, source, key, value, confidence FROM signals")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let hash: ContentHash = r.get(0)?;
        if !wanted.contains(&hash) {
            continue;
        }
        out.entry(hash).or_default().push(Signal {
            source: r.get(1)?,
            key: r.get(2)?,
            value: r.get(3)?,
            confidence: r.get(4)?,
        });
    }
    Ok(out)
}

/// Library-wide folder statistics: for each depth, the level most folders there are
/// evidence for, if at least 30% are. Deeper unmapped depths continue the hierarchy
/// one level down. Flat or foreign layouts ("Downloads/…") stay unmapped.
fn depth_map(vocab: &Vocab, items: &[ItemRow], product_dirs: &[Option<String>]) -> DepthMap {
    let levels = vocab.levels.len();
    let mut totals: Vec<usize> = Vec::new();
    let mut hits: Vec<Vec<usize>> = Vec::new();
    let mut cache: HashMap<String, Option<usize>> = HashMap::new();
    for (item, product_dir) in items.iter().zip(product_dirs) {
        for (k, name) in evidence::folders(&item.path, product_dir.as_deref())
            .into_iter()
            .enumerate()
        {
            if totals.len() <= k {
                totals.push(0);
                hits.push(vec![0; levels]);
            }
            if evidence::is_junk_folder(name) {
                continue;
            }
            totals[k] += 1;
            let level = *cache
                .entry(name.to_owned())
                .or_insert_with(|| evidence::folder_level(vocab, name));
            if let Some(level) = level {
                hits[k][level] += 1;
            }
        }
    }
    let mut map: DepthMap = Vec::with_capacity(totals.len());
    for k in 0..totals.len() {
        let best = hits[k]
            .iter()
            .enumerate()
            .max_by_key(|(_, n)| **n)
            .filter(|(_, n)| **n > 0);
        let direct = best.and_then(|(level, n)| {
            let ratio = *n as f64 / totals[k].max(1) as f64;
            (ratio >= 0.3).then_some((level, ratio))
        });
        let inherited = match map.last() {
            Some(Some((level, strength))) if level + 1 < levels => {
                Some((level + 1, strength * 0.9))
            }
            _ => None,
        };
        map.push(direct.or(inherited));
    }
    map
}

/// Resolve a user-typed path of names (`D&D/5e/Adventures/Curse of Strahd`) to a place
/// (one value per named level), creating missing values as `confirmed` (seed names and
/// aliases are used when a name is known). Optional levels are skipped when fewer names
/// than levels are given. For product libraries a name beyond the node levels is the
/// product title. Returns the place (empty if no name was given) and the product title.
///
/// Writes into `conn` without committing: the caller's transaction also holds the
/// assignment, so a refused assignment leaves no nodes behind (review C33).
pub(crate) fn resolve_user_path(
    conn: &Connection,
    schema: &Schema,
    seed: &BTreeMap<String, Vec<SeedNode>>,
    names: &[&str],
) -> Result<(Vec<i64>, Option<String>)> {
    let levels = LevelSpec::from_schema(schema);
    let products = product_items(schema);
    let mut vocab = Vocab::load(conn, levels.clone(), seed)?;
    let names: Vec<&str> = names
        .iter()
        .map(|n| n.trim())
        .filter(|n| !n.is_empty())
        .collect();
    let mut parent: Option<usize> = None;
    let mut chain: Vec<usize> = Vec::new();
    let mut product = None;
    let mut level = 0;
    let mut i = 0;
    while i < names.len() {
        if level >= levels.len() {
            if products {
                product = Some(names[i..].join(" - "));
            } else {
                return Err(crate::Error::InvalidOntology(format!(
                    "too many path segments: the hierarchy has {} levels",
                    levels.len()
                )));
            }
            break;
        }
        let needed = levels.len() - level + usize::from(products);
        let remaining = names.len() - i;
        let name = names[i];
        if vocab.key(level, name).is_empty() {
            // The same refusal as `Catalog::node_create` (review C17).
            return Err(crate::Error::InvalidOntology(
                "node names cannot be empty".into(),
            ));
        }
        // Too few names for every level: skip an optional one, unless the name is
        // known vocabulary of that level ("5e" is an edition; review C4).
        if levels[level].optional
            && remaining < needed
            && !known_at_level(&vocab, level, parent, name)
        {
            level += 1;
            continue;
        }
        let node = match vocab.match_text(level, parent, name) {
            vocab::Match::Node(n, q) if q >= 1.0 => n,
            vocab::Match::Template(t, q) if q >= 1.0 => vocab.instantiate(t, parent),
            _ => vocab.add_node(level, parent, name, Status::Confirmed),
        };
        chain.push(node);
        parent = Some(node);
        level += 1;
        i += 1;
    }
    let Some(&leaf) = chain.last() else {
        return Ok((Vec::new(), product));
    };
    for index in vocab.unsaved_in_order(leaf) {
        let node = &vocab.nodes[index];
        let type_id = vocab.levels[node.level].type_id.clone();
        let id = ontology::value_of(conn, &type_id, &node.name, ontology::CONFIRMED)?;
        // An explicit choice of a rejected name clears the rejection (review C1).
        ontology::clear_rejection(conn, &type_id, &node.name)?;
        for alias in &node.new_aliases {
            ontology::add_alias(conn, id, alias)?;
        }
        vocab.nodes[index].db = Some(id);
    }
    ontology::bump_rev(conn)?;
    Ok((
        chain.iter().filter_map(|&n| vocab.nodes[n].db).collect(),
        product,
    ))
}

/// Whether `name` is known vocabulary at `level` under `parent`: an existing child, a
/// seed entry or template, or (for editions) an edition marker like `5e`.
fn known_at_level(vocab: &Vocab, level: usize, parent: Option<usize>, name: &str) -> bool {
    match vocab.match_text(level, parent, name) {
        vocab::Match::Node(_, q) | vocab::Match::Template(_, q) if q >= 1.0 => return true,
        _ => {}
    }
    vocab.levels[level].type_id == "edition" && {
        let key = crate::ontology::normalize::edition_key(name);
        let digits = key.strip_suffix('e').unwrap_or("");
        !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit() || c == '.')
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset::Preset;

    #[test]
    fn levels_drop_the_item_level() {
        let ttrpg = LevelSpec::from_schema(&Preset::get("ttrpg").unwrap().schema);
        let ids: Vec<_> = ttrpg.iter().map(|l| l.type_id.as_str()).collect();
        assert_eq!(ids, ["system", "edition", "category"]);
        assert!(ttrpg[1].optional && !ttrpg[0].optional);
        let comics = LevelSpec::from_schema(&Preset::get("comics").unwrap().schema);
        assert_eq!(comics.len(), 2);
        let books = LevelSpec::from_schema(&Preset::get("books").unwrap().schema);
        assert!(books[1].optional);
    }
}
