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
mod group;
mod resolve;
mod vocab;

pub use resolve::Reason;

use crate::{
    catalog::Catalog,
    extract::{self, ExtractReport, Signal},
    hash::ContentHash,
    library::Schema,
    ontology::{self, PROPOSED},
    preset::SeedNode,
    Result,
};
use evidence::{DepthMap, ItemInput};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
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
    /// Proposed nodes added to the ontology.
    pub nodes_created: usize,
    /// Proposed nodes removed because nothing uses them any more.
    pub nodes_pruned: usize,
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
    pub fn from_schema(schema: &Schema) -> Vec<LevelSpec> {
        let mut levels: Vec<&String> = schema.levels.iter().collect();
        if levels.len() > 1 && levels.last().is_some_and(|l| **l == schema.item) {
            levels.pop();
        }
        levels
            .into_iter()
            .map(|level| LevelSpec {
                type_id: level.clone(),
                optional: schema.template.contains(&format!("{{{level}?")),
            })
            .collect()
    }

    /// Minimum similarity for a fuzzy match, `None` for exact-only levels.
    pub fn fuzzy_threshold(&self) -> Option<f64> {
        match self.type_id.as_str() {
            "edition" => None,
            "category" => Some(0.86),
            _ => Some(0.88),
        }
    }
}

/// Whether the schema's item is a product made of several files (TTRPG).
pub(crate) fn product_items(schema: &Schema) -> bool {
    schema.levels.last().is_some_and(|l| *l == schema.item) && schema.levels.len() > 1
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

/// Run a full analysis. Usually called through [`crate::Library::analyze`].
pub fn analyze(
    catalog: &mut Catalog,
    root: &Path,
    schema: &Schema,
    seed: &BTreeMap<String, Vec<SeedNode>>,
    progress: &dyn AnalysisSink,
    cancel: &AtomicBool,
) -> Result<AnalyzeReport> {
    let mut report = AnalyzeReport {
        extract: extract::run(catalog, root, progress, cancel)?,
        ..AnalyzeReport::default()
    };
    if report.extract.cancelled || cancel.load(Ordering::Relaxed) {
        report.cancelled = true;
        return Ok(report);
    }
    let levels = LevelSpec::from_schema(schema);
    let products = product_items(schema);

    // Group files into items.
    progress.progress(AnalysisProgress {
        phase: AnalysisPhase::Grouping,
        done: 0,
        total: 0,
        current_path: None,
    });
    let vocab = Vocab::load(catalog.conn(), levels.clone(), seed)?;
    let files = load_files(catalog.conn())?;
    let dirs = group::DirIndex::new(files.iter().map(|f| f.path.as_str()));
    let classifier = |name: &str| is_classifier(&vocab, name);
    let groups = group::plan(&files, &dirs, products, &classifier);
    {
        let tx = catalog.conn_mut().transaction()?;
        for g in &groups {
            report.joined += apply_group(&tx, &files, g)?;
        }
        tx.commit()?;
    }
    drop(vocab);
    if cancel.load(Ordering::Relaxed) {
        report.cancelled = true;
        return Ok(report);
    }

    // Evidence per item.
    let mut vocab = Vocab::load(catalog.conn(), levels, seed)?;
    let items = load_items(catalog.conn())?;
    let signals = load_signals(catalog.conn(), items.iter().map(|i| i.hash).collect())?;
    let product_dirs: Vec<Option<String>> = items
        .iter()
        .map(|item| {
            if products {
                dirs.product_dir_of(&item.path, &|n| is_classifier(&vocab, n))
                    .map(|(dir, _)| dir)
            } else {
                None
            }
        })
        .collect();
    let depth = depth_map(&vocab, &items, &product_dirs);
    let empty = Vec::new();
    let mut evidence: Vec<evidence::Evidence> = items
        .iter()
        .zip(&product_dirs)
        .map(|(item, product_dir)| {
            evidence::build(
                &vocab,
                &depth,
                &ItemInput {
                    item_id: item.id,
                    path: &item.path,
                    signals: signals.get(&item.hash).unwrap_or(&empty),
                    product_dir: product_dir.as_deref(),
                    products,
                },
            )
        })
        .collect();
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
                report.cancelled = true;
                return Ok(report);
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
    let tx = catalog.conn_mut().transaction()?;
    for outcome in &outcomes {
        if outcome.rejected {
            // Never suggest a rejected path again.
            tx.prepare_cached("DELETE FROM suggestions WHERE item_id = ?1")?
                .execute([outcome.item_id])?;
            continue;
        }
        let mut leaf = None;
        if let Some(&last) = outcome.path.last() {
            for index in vocab.unsaved_in_order(last) {
                let node = &vocab.nodes[index];
                let parent = node.parent.and_then(|p| vocab.nodes[p].db);
                let type_id = &vocab.levels[node.level].type_id;
                let id = ontology::insert_node(&tx, type_id, parent, &node.name, PROPOSED)?;
                for alias in &node.new_aliases {
                    ontology::add_alias(&tx, id, alias)?;
                }
                vocab.nodes[index].db = Some(id);
                vocab.nodes[index].status = Status::Proposed;
                report.nodes_created += 1;
            }
            leaf = vocab.nodes[last].db;
        }
        let reasons = serde_json::to_string(&outcome.reasons).unwrap_or_else(|_| "[]".into());
        let fields = serde_json::to_string(&outcome.fields).unwrap_or_else(|_| "{}".into());
        tx.prepare_cached(
            "INSERT INTO suggestions(item_id, leaf_node, fields, confidence, reasons, created)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(item_id) DO UPDATE SET leaf_node = excluded.leaf_node,
               fields = excluded.fields, confidence = excluded.confidence,
               reasons = excluded.reasons, created = excluded.created",
        )?
        .execute(params![
            outcome.item_id,
            leaf,
            fields,
            outcome.confidence,
            reasons,
            now
        ])?;
        tx.prepare_cached(
            "UPDATE items SET status = 'proposed' WHERE id = ?1 AND status = 'inbox'",
        )?
        .execute([outcome.item_id])?;
        report.suggestions += 1;
        if outcome.confidence >= HIGH_CONFIDENCE {
            report.confident += 1;
        }
    }
    report.items = outcomes.len();
    report.nodes_pruned = prune_proposed(&tx)?;
    if report.nodes_created > 0 || report.nodes_pruned > 0 {
        ontology::bump_rev(&tx)?;
    }
    tx.commit()?;
    Ok(report)
}

/// Delete proposed nodes that no item, suggestion, tag or child uses.
pub(crate) fn prune_proposed(conn: &Connection) -> Result<usize> {
    let mut total = 0;
    loop {
        let deleted = conn.execute(
            "DELETE FROM nodes WHERE status = 'proposed'
               AND id NOT IN (SELECT leaf_node FROM items WHERE leaf_node IS NOT NULL)
               AND id NOT IN (SELECT leaf_node FROM suggestions WHERE leaf_node IS NOT NULL)
               AND id NOT IN (SELECT node_id FROM item_tags)
               AND id NOT IN (SELECT parent_id FROM nodes WHERE parent_id IS NOT NULL)",
            [],
        )?;
        if deleted == 0 {
            return Ok(total);
        }
        total += deleted;
    }
}

fn load_files(conn: &Connection) -> Result<Vec<group::FileRef>> {
    let mut stmt = conn.prepare(
        "SELECT b.hash, b.item_id, min(l.path),
                i.grouping = 'auto' AND i.status IN ('inbox', 'proposed') AND i.assigned_by IS NULL
         FROM blobs b
         JOIN locations l ON l.hash = b.hash AND l.state = 'present'
         LEFT JOIN items i ON i.id = b.item_id
         GROUP BY b.hash
         ORDER BY min(l.path)",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(group::FileRef {
            hash: r.get(0)?,
            item: r.get(1)?,
            path: r.get(2)?,
            groupable: r.get::<_, Option<bool>>(3)?.unwrap_or(false),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Join the members of a planned group into the main file's item.
fn apply_group(conn: &Connection, files: &[group::FileRef], g: &group::Group) -> Result<usize> {
    let Some(&(main, _)) = g.members.first() else {
        return Ok(0);
    };
    let main_file = &files[main];
    let (Some(target), true) = (main_file.item, main_file.groupable) else {
        return Ok(0);
    };
    let mut roles: HashMap<ContentHash, &str> = HashMap::new();
    let mut sources: Vec<i64> = Vec::new();
    for &(index, role) in &g.members {
        let file = &files[index];
        if !file.groupable {
            continue;
        }
        roles.insert(file.hash, role);
        if let Some(item) = file.item.filter(|&i| i != target) {
            if !sources.contains(&item) {
                sources.push(item);
            }
        }
    }
    if sources.is_empty() {
        return Ok(0);
    }
    crate::review::join_items(conn, target, &sources, &roles, Some(main_file.hash))?;
    Ok(sources.len())
}

struct ItemRow {
    id: i64,
    hash: ContentHash,
    path: String,
}

/// Undecided items with their main blob's first present path.
fn load_items(conn: &Connection) -> Result<Vec<ItemRow>> {
    let mut stmt = conn.prepare(
        "SELECT i.id, b.hash, min(l.path)
         FROM items i
         JOIN blobs b ON b.item_id = i.id
         JOIN locations l ON l.hash = b.hash AND l.state = 'present'
         WHERE i.status IN ('inbox', 'proposed') AND i.assigned_by IS NULL
         GROUP BY i.id, b.hash
         ORDER BY i.id, b.preferred DESC, b.role = 'main' DESC, min(l.path)",
    )?;
    let mut items: Vec<ItemRow> = Vec::new();
    let rows = stmt.query_map([], |r| {
        Ok(ItemRow {
            id: r.get(0)?,
            hash: r.get(1)?,
            path: r.get(2)?,
        })
    })?;
    for row in rows {
        let row = row?;
        if items.last().is_some_and(|last| last.id == row.id) {
            continue;
        }
        items.push(row);
    }
    Ok(items)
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

/// Resolve a user-typed path of names (`D&D/5e/Adventures/Curse of Strahd`) to a leaf
/// node, creating missing nodes as `confirmed` (seed names and aliases are used when
/// a name is known). Optional levels are skipped when fewer names than levels are
/// given. For product libraries a name beyond the node levels is the product title.
/// Returns the leaf node (if any name was given) and the product title.
pub(crate) fn resolve_user_path(
    catalog: &mut Catalog,
    schema: &Schema,
    seed: &BTreeMap<String, Vec<SeedNode>>,
    names: &[&str],
) -> Result<(Option<i64>, Option<String>)> {
    let levels = LevelSpec::from_schema(schema);
    let products = product_items(schema);
    let mut vocab = Vocab::load(catalog.conn(), levels.clone(), seed)?;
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
        if levels[level].optional && remaining < needed {
            level += 1;
            continue;
        }
        let name = names[i];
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
        return Ok((None, product));
    };
    let tx = catalog.conn_mut().transaction()?;
    for index in vocab.unsaved_in_order(leaf) {
        let node = &vocab.nodes[index];
        let parent_id = node.parent.and_then(|p| vocab.nodes[p].db);
        let type_id = vocab.levels[node.level].type_id.clone();
        ontology::check_parent(&tx, &type_id, parent_id)?;
        let id = ontology::insert_node(&tx, &type_id, parent_id, &node.name, ontology::CONFIRMED)?;
        for alias in &node.new_aliases {
            ontology::add_alias(&tx, id, alias)?;
        }
        vocab.nodes[index].db = Some(id);
    }
    ontology::bump_rev(&tx)?;
    tx.commit()?;
    Ok((vocab.nodes[leaf].db, product))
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
