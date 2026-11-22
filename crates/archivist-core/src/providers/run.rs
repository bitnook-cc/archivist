//! Running approved providers over items ([`crate::Library::providers_run`]).
//!
//! For each enabled provider that this machine approved (in `[providers] enabled`
//! order) and each item's main file it accepts: the answer is taken from
//! `provider_cache` by (hash, provider id, version, config hash), or asked for (a
//! limited number of files at a time, each with the provider's timeout). Answers
//! replace the item's `provider:<id>` signals. A failure is counted and reported, never
//! aborts the run. Afterwards analysis runs again, so the new signals reach the
//! suggestions; nothing is assigned directly.

use super::{
    build, entries, text, LibraryHint, ProviderEnv, RequestSignal, TagProvider, TagRequest,
    TagResponse,
};
use crate::{
    analyze::{AnalysisProgress, AnalysisSink, AnalyzeReport},
    extract::{insert_signals, Signal},
    hash::ContentHash,
    library::Library,
    preset::SeedNode,
    thumbs::RenderConfig,
    Result,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
};

/// Which items to ask about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "uids", rename_all = "kebab-case")]
pub enum ProviderScope {
    /// Undecided items (inbox and proposed, not assigned).
    Inbox,
    /// These items (uids).
    Items(Vec<String>),
    /// Every item.
    All,
}

/// Stage of a provider run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderPhase {
    /// Asking `provider`; `done`/`total` count its files.
    Asking,
    /// Re-running analysis with the new signals.
    Analyzing,
}

/// A progress update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProviderProgress {
    pub phase: ProviderPhase,
    /// The provider being asked (empty while analyzing).
    pub provider: String,
    pub done: u64,
    /// 0 when unknown.
    pub total: u64,
    pub current_path: Option<String>,
}

/// Receives provider progress. Called from worker threads, hence `Sync`.
pub trait ProviderSink: Sync {
    fn progress(&self, update: ProviderProgress);
}

impl<F: Fn(ProviderProgress) + Sync> ProviderSink for F {
    fn progress(&self, update: ProviderProgress) {
        self(update)
    }
}

impl ProviderSink for crate::scan::NoProgress {
    fn progress(&self, _update: ProviderProgress) {}
}

/// What one provider did in a run.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ProviderRunStats {
    pub id: String,
    /// Files asked (requests made).
    pub asked: usize,
    /// Files answered from the cache.
    pub cached: usize,
    /// Files that failed (not cached; asked again next time).
    pub failed: usize,
    /// Files this provider does not take (media type).
    pub skipped: usize,
    /// Tags received (asked and cached).
    pub tags: usize,
}

/// One failed file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProviderFailure {
    pub provider: String,
    pub path: String,
    pub message: String,
}

/// Failures kept in a report (the counts cover all).
pub const MAX_REPORTED_FAILURES: usize = 50;

/// What a provider run did.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ProviderReport {
    /// Items in scope (with a present main file).
    pub items: usize,
    /// Per provider that ran, in order.
    pub providers: Vec<ProviderRunStats>,
    /// Enabled providers this machine has not approved (or whose config changed since):
    /// they did not run.
    pub not_approved: Vec<String>,
    /// Enabled providers with an invalid definition: `(id, error)`.
    pub invalid: Vec<(String, String)>,
    /// Approved providers that need a login or API key this computer has not saved:
    /// `(id, reason)` ("needs your Metron login"). They did not run.
    pub missing_credential: Vec<(String, String)>,
    /// Items whose provider signals changed.
    pub touched: usize,
    /// Items some provider had an answer for (tags or fields), asked now or taken from
    /// the cache: a repeat run reports the same number.
    pub answered: usize,
    /// The first [`MAX_REPORTED_FAILURES`] failures.
    pub failures: Vec<ProviderFailure>,
    /// The analysis run afterwards (when something changed).
    pub analysis: Option<AnalyzeReport>,
    pub cancelled: bool,
}

/// An item's main file.
struct Target {
    hash: ContentHash,
    media_type: String,
    /// Library-relative, NFC, `/`-separated.
    path: String,
    abs: PathBuf,
    signals: Vec<RequestSignal>,
}

/// Known names per level, at most this many per level and overall.
const KNOWN_PER_LEVEL: usize = 200;
const KNOWN_TOTAL: usize = 500;
/// Signals and value length sent per request.
const MAX_SIGNALS: usize = 100;
const MAX_SIGNAL_CHARS: usize = 500;
/// Confidence given to response fields, and the highest kept for tags (provider tags
/// are capped again during resolution unless they name a known node).
const FIELD_CONFIDENCE: f64 = 0.6;
const MAX_TAG_CONFIDENCE: f64 = 0.95;

struct AnalysisAdapter<'a>(&'a dyn ProviderSink);

impl AnalysisSink for AnalysisAdapter<'_> {
    fn progress(&self, update: AnalysisProgress) {
        self.0.progress(ProviderProgress {
            phase: ProviderPhase::Analyzing,
            provider: String::new(),
            done: update.done,
            total: update.total,
            current_path: update.current_path,
        });
    }
}

struct Quiet;
impl AnalysisSink for Quiet {
    fn progress(&self, _update: AnalysisProgress) {}
}

pub(crate) fn run(
    library: &mut Library,
    env: &ProviderEnv,
    scope: &ProviderScope,
    sink: &dyn ProviderSink,
    cancel: &AtomicBool,
) -> Result<ProviderReport> {
    let mut report = ProviderReport::default();
    let root = library.root().to_owned();
    let (_, all) = entries(&root)?;
    let library_id = library.config().id.clone();
    let kind = library.config().kind.clone();
    let levels = library.config().schema.node_levels();

    // Approved, enabled, valid providers, in order. Only the approval store grants
    // permission; `enabled` alone never does.
    let mut providers: Vec<(Box<dyn TagProvider>, String, usize)> = Vec::new();
    for entry in all.iter().filter(|e| e.enabled) {
        let parsed = match &entry.parsed {
            Ok(parsed) => parsed,
            Err(error) => {
                report.invalid.push((entry.id.clone(), error.clone()));
                continue;
            }
        };
        if !env
            .approvals
            .is_approved(&library_id, &entry.id, &entry.config_hash)?
        {
            report.not_approved.push(entry.id.clone());
            continue;
        }
        if let Some(reason) = super::missing_credential(env, parsed)? {
            report.missing_credential.push((entry.id.clone(), reason));
            continue;
        }
        providers.push((
            build(&root, &kind, &levels, env, entry, parsed)?,
            entry.config_hash.clone(),
            parsed.concurrency(),
        ));
    }
    if providers.is_empty() {
        return Ok(report);
    }

    // Signals must be current (cheap when they are).
    let renderer = library.renderer().cloned();
    let extract = crate::extract::run(
        library.catalog_mut(),
        &root,
        renderer.as_ref(),
        &Quiet,
        cancel,
    )?;
    if extract.cancelled {
        report.cancelled = true;
        return Ok(report);
    }
    let abs_root = std::path::absolute(&root).unwrap_or_else(|_| root.clone());
    let targets = load_targets(library.catalog().conn(), &abs_root, scope)?;
    report.items = targets.len();
    let hint = LibraryHint {
        kind: kind.clone(),
        levels: levels.clone(),
        known: known_names(library.catalog().conn(), &levels, &library.seed())?,
    };

    let mut touched: HashSet<ContentHash> = HashSet::new();
    let mut answered: HashSet<ContentHash> = HashSet::new();
    for (provider, config_hash, limit) in &providers {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        let stats = run_one(
            library.catalog_mut().conn_mut(),
            renderer.as_ref(),
            provider.as_ref(),
            config_hash,
            *limit,
            &targets,
            &hint,
            &levels,
            sink,
            cancel,
            &mut report.failures,
            &mut touched,
            &mut answered,
        )?;
        report.providers.push(stats);
    }
    report.touched = touched.len();
    report.answered = targets
        .iter()
        .filter(|t| answered.contains(&t.hash))
        .count();
    if cancel.load(Ordering::Relaxed) {
        report.cancelled = true;
    }
    if !touched.is_empty() && !report.cancelled {
        report.analysis = Some(library.analyze(&AnalysisAdapter(sink), cancel)?);
    } else if report.answered > 0 && !report.cancelled {
        // Nothing new, all from the cache: suggest again from the stored signals
        // anyway (no file is read), so suggestions written by an older resolution
        // follow the current rules without asking any service again.
        report.analysis = Some(library.refresh_suggestions()?);
        // Tags from cached answers a library has not applied yet (an older version).
        library.tags_refresh()?;
    }
    Ok(report)
}

/// Whether an answer says anything (an empty one is "don't know").
fn has_answer(response: &TagResponse) -> bool {
    !response.tags.is_empty() || !response.fields.is_empty()
}

#[allow(clippy::too_many_arguments)]
fn run_one(
    conn: &mut Connection,
    renderer: Option<&RenderConfig>,
    provider: &dyn TagProvider,
    config_hash: &str,
    limit: usize,
    targets: &[Target],
    hint: &LibraryHint,
    levels: &[String],
    sink: &dyn ProviderSink,
    cancel: &AtomicBool,
    failures: &mut Vec<ProviderFailure>,
    touched: &mut HashSet<ContentHash>,
    answered: &mut HashSet<ContentHash>,
) -> Result<ProviderRunStats> {
    let id = provider.id().to_owned();
    let mut stats = ProviderRunStats {
        id: id.clone(),
        ..ProviderRunStats::default()
    };
    let source = format!("{}{id}", crate::analyze::PROVIDER_PREFIX);
    let mut todo: Vec<&Target> = Vec::new();
    // Duplicate content is asked once.
    let mut seen: HashSet<ContentHash> = HashSet::new();
    for target in targets {
        if !provider.accepts(&target.media_type) {
            stats.skipped += 1;
            continue;
        }
        if !seen.insert(target.hash) {
            continue;
        }
        match cached(conn, target.hash, &id, provider.version(), config_hash)? {
            Some(response) => {
                stats.cached += 1;
                stats.tags += response.tags.len();
                if has_answer(&response) {
                    answered.insert(target.hash);
                }
                if apply(conn, target.hash, &source, &response, levels)? {
                    touched.insert(target.hash);
                }
            }
            None => todo.push(target),
        }
    }
    let total = todo.len() as u64;
    if todo.is_empty() {
        return Ok(stats);
    }
    let wants = provider.wants();
    let workers = limit.clamp(1, todo.len());
    let next = AtomicUsize::new(0);
    let (tx, rx) = mpsc::channel::<(usize, Result<TagResponse>)>();
    std::thread::scope(|scope| -> Result<()> {
        for _ in 0..workers {
            let tx = tx.clone();
            let (next, todo) = (&next, &todo);
            scope.spawn(move || loop {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(target) = todo.get(index) else {
                    return;
                };
                let name = target
                    .path
                    .rsplit('/')
                    .next()
                    .unwrap_or(&target.path)
                    .to_owned();
                let request = TagRequest {
                    hash: target.hash.to_string(),
                    path: if wants.absolute_path {
                        target.abs.to_string_lossy().into_owned()
                    } else {
                        target.path.clone()
                    },
                    name,
                    media_type: target.media_type.clone(),
                    library: LibraryHint {
                        known: if wants.known {
                            hint.known.clone()
                        } else {
                            BTreeMap::new()
                        },
                        ..hint.clone()
                    },
                    signals: target.signals.clone(),
                    text: text::excerpt(
                        &target.abs,
                        &target.media_type,
                        wants.text_chars,
                        renderer,
                    ),
                };
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    provider.tag(&request)
                }))
                .unwrap_or_else(|_| Err(crate::Error::Provider("the provider panicked".into())));
                if tx.send((index, result)).is_err() {
                    return;
                }
            });
        }
        drop(tx);
        for (done, (index, result)) in (1u64..).zip(rx) {
            let target = todo[index];
            sink.progress(ProviderProgress {
                phase: ProviderPhase::Asking,
                provider: id.clone(),
                done,
                total,
                current_path: Some(target.path.clone()),
            });
            match result {
                Ok(response) => {
                    stats.asked += 1;
                    stats.tags += response.tags.len();
                    if has_answer(&response) {
                        answered.insert(target.hash);
                    }
                    store(
                        conn,
                        target.hash,
                        &id,
                        provider.version(),
                        config_hash,
                        &response,
                    )?;
                    if apply(conn, target.hash, &source, &response, levels)? {
                        touched.insert(target.hash);
                    }
                }
                Err(e) => {
                    stats.asked += 1;
                    stats.failed += 1;
                    tracing::debug!(provider = %id, path = %target.path, %e, "provider failed");
                    if failures.len() < MAX_REPORTED_FAILURES {
                        failures.push(ProviderFailure {
                            provider: id.clone(),
                            path: target.path.clone(),
                            message: e.to_string(),
                        });
                    }
                }
            }
        }
        Ok(())
    })?;
    Ok(stats)
}

fn cached(
    conn: &Connection,
    hash: ContentHash,
    provider: &str,
    version: &str,
    config_hash: &str,
) -> Result<Option<TagResponse>> {
    let text: Option<String> = conn
        .prepare_cached(
            "SELECT response FROM provider_cache
             WHERE hash = ?1 AND provider = ?2 AND version = ?3 AND config = ?4",
        )?
        .query_row(params![hash, provider, version, config_hash], |r| r.get(0))
        .optional()?;
    // An unreadable cached answer is asked again.
    Ok(text.and_then(|t| TagResponse::from_json(&t).ok()))
}

fn store(
    conn: &Connection,
    hash: ContentHash,
    provider: &str,
    version: &str,
    config_hash: &str,
    response: &TagResponse,
) -> Result<()> {
    let text = serde_json::to_string(response).expect("response serializes");
    conn.prepare_cached(
        "INSERT INTO provider_cache(hash, provider, version, config, response, created)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(hash, provider, version, config) DO UPDATE SET
           response = excluded.response, created = excluded.created",
    )?
    .execute(params![
        hash,
        provider,
        version,
        config_hash,
        text,
        crate::journal::unix_now()
    ])?;
    Ok(())
}

/// The signals of a response: each tag under its type (a tag's `parent` also names
/// the level above, unless the response tags that level itself), each field under its
/// name.
pub(crate) fn signals_of(source: &str, response: &TagResponse, levels: &[String]) -> Vec<Signal> {
    let mut out = Vec::new();
    for tag in &response.tags {
        let confidence = tag.confidence.clamp(0.0, MAX_TAG_CONFIDENCE);
        out.push(Signal::new(source, &tag.kind, &tag.value, confidence));
        let Some(parent) = &tag.parent else { continue };
        let Some(level) = levels.iter().position(|l| *l == tag.kind) else {
            continue;
        };
        if level == 0 {
            continue;
        }
        let parent_type = &levels[level - 1];
        if !response.tags.iter().any(|t| t.kind == *parent_type) {
            out.push(Signal::new(source, parent_type, parent, confidence * 0.9));
        }
    }
    for (key, value) in &response.fields {
        if !response.tags.iter().any(|t| t.kind == *key) {
            out.push(Signal::new(source, key, value, FIELD_CONFIDENCE));
        }
    }
    out
}

/// Replace the blob's signals from `source`; returns whether they changed.
fn apply(
    conn: &Connection,
    hash: ContentHash,
    source: &str,
    response: &TagResponse,
    levels: &[String],
) -> Result<bool> {
    let new = signals_of(source, response, levels);
    let mut old: Vec<(String, String, f64)> = conn
        .prepare_cached(
            "SELECT key, value, confidence FROM signals WHERE hash = ?1 AND source = ?2",
        )?
        .query_map(params![hash, source], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut fresh: Vec<(String, String, f64)> = new
        .iter()
        .map(|s| (s.key.clone(), s.value.clone(), s.confidence))
        .collect();
    let order = |a: &(String, String, f64), b: &(String, String, f64)| {
        (&a.0, &a.1).cmp(&(&b.0, &b.1)).then(a.2.total_cmp(&b.2))
    };
    old.sort_by(order);
    fresh.sort_by(order);
    if old == fresh {
        return Ok(false);
    }
    conn.prepare_cached("DELETE FROM signals WHERE hash = ?1 AND source = ?2")?
        .execute(params![hash, source])?;
    insert_signals(conn, hash, &new)?;
    Ok(true)
}

/// Items in scope with their main file (preferred, else role `main`) and a present
/// location.
fn load_targets(
    conn: &Connection,
    abs_root: &std::path::Path,
    scope: &ProviderScope,
) -> Result<Vec<Target>> {
    let filter = match scope {
        ProviderScope::Inbox => {
            "i.status IN ('inbox', 'proposed') AND i.assigned_by IS NULL".to_owned()
        }
        ProviderScope::All => "1".to_owned(),
        ProviderScope::Items(_) => "i.uid IN (SELECT value FROM json_each(?1))".to_owned(),
    };
    let sql = format!(
        "SELECT i.id, b.hash, b.media_type, min(l.path), l.disk_path
         FROM items i
         JOIN blobs b ON b.item_id = i.id
         JOIN locations l ON l.hash = b.hash AND l.state = 'present'
         WHERE {filter}
         GROUP BY i.id, b.hash
         ORDER BY i.id, b.preferred DESC, b.role = 'main' DESC, min(l.path)"
    );
    let mut stmt = conn.prepare(&sql)?;
    let map = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(i64, ContentHash, String, String, Option<String>)> {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
    };
    let rows: Vec<_> = match scope {
        ProviderScope::Items(uids) => {
            let json = serde_json::to_string(uids).expect("uids serialize");
            stmt.query_map([json], map)?
                .collect::<rusqlite::Result<_>>()?
        }
        _ => stmt.query_map([], map)?.collect::<rusqlite::Result<_>>()?,
    };
    let mut signal_stmt = conn.prepare_cached(
        "SELECT source, key, value FROM signals
         WHERE hash = ?1 AND source NOT LIKE 'provider:%' ORDER BY rowid",
    )?;
    let mut targets: Vec<Target> = Vec::new();
    let mut last_item = None;
    for (item, hash, media_type, path, disk_path) in rows {
        if last_item == Some(item) {
            continue; // only the item's main file
        }
        last_item = Some(item);
        let signals = signal_stmt
            .query_map([hash], |r| {
                Ok(RequestSignal {
                    source: r.get(0)?,
                    key: r.get(1)?,
                    value: r
                        .get::<_, String>(2)?
                        .chars()
                        .take(MAX_SIGNAL_CHARS)
                        .collect(),
                })
            })?
            .take(MAX_SIGNALS)
            .collect::<rusqlite::Result<_>>()?;
        targets.push(Target {
            hash,
            media_type,
            abs: crate::filing::fsops::abs_path(abs_root, disk_path.as_deref().unwrap_or(&path)),
            path,
            signals,
        });
    }
    Ok(targets)
}

/// Names the library uses per level (confirmed first), then seed names, pruned.
fn known_names(
    conn: &Connection,
    levels: &[String],
    seed: &BTreeMap<String, Vec<SeedNode>>,
) -> Result<BTreeMap<String, Vec<String>>> {
    fn seed_names(nodes: &[SeedNode], type_id: &str, here: &str, out: &mut Vec<String>) {
        for node in nodes {
            if here == type_id {
                out.push(node.name.clone());
            }
            for (child_type, children) in &node.children {
                seed_names(children, type_id, child_type, out);
            }
        }
    }
    let mut out = BTreeMap::new();
    let mut total = 0;
    let mut stmt = conn.prepare(
        "SELECT name FROM nodes WHERE type_id = ?1
         ORDER BY status = 'confirmed' DESC, sort_name, id",
    )?;
    for level in levels {
        let mut names: Vec<String> = stmt
            .query_map([level], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for (seed_type, nodes) in seed {
            seed_names(nodes, level, seed_type, &mut names);
        }
        let mut seen = HashSet::new();
        names.retain(|n| seen.insert(n.to_lowercase()));
        names.truncate(KNOWN_PER_LEVEL.min(KNOWN_TOTAL - total));
        total += names.len();
        if !names.is_empty() {
            out.insert(level.clone(), names);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::Tag;

    #[test]
    fn parents_and_fields_become_signals() {
        let levels = vec!["system".to_owned(), "edition".to_owned()];
        let response = TagResponse {
            tags: vec![Tag {
                kind: "edition".into(),
                value: "5e".into(),
                parent: Some("D&D".into()),
                confidence: 1.0,
            }],
            fields: [("year".to_owned(), "2014".to_owned())].into(),
        };
        let signals = signals_of("provider:x", &response, &levels);
        let get = |key: &str| signals.iter().find(|s| s.key == key).unwrap();
        assert_eq!(get("edition").confidence, MAX_TAG_CONFIDENCE);
        assert_eq!(get("system").value, "D&D");
        assert_eq!(get("year").confidence, FIELD_CONFIDENCE);
    }
}
