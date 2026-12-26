//! Running approved providers over items ([`crate::Library::providers_run`]).
//!
//! For each enabled provider that this machine approved (in `[providers] enabled`
//! order) and each item's main file it accepts: the answer is taken from
//! `provider_cache` by (hash, provider id, version, config hash + a hash of the
//! request's inputs), or asked for (a limited number of files at a time, each with the
//! provider's timeout). The request inputs are part of the key (review P9), so a
//! corrected file name or ComicInfo asks again; "don't know" answers are kept for
//! [`EMPTY_ANSWER_DAYS`] only, and [`ProviderOptions::refresh`] ignores the cache.
//! Answers replace the item's `provider:<id>` signals. A failure is counted and
//! reported, never aborts the run; after [`MAX_TIMEOUTS_IN_A_ROW`] timeouts a provider
//! is not asked again in that run. Cancel stops a running command at once. Afterwards
//! analysis runs again, so the new signals reach the suggestions; nothing is assigned
//! directly.

use super::{
    build, entries, text, LibraryHint, ProviderEnv, RequestSignal, TagProvider, TagRequest,
    TagResponse, Wants,
};
use crate::{
    analyze::{AnalysisProgress, AnalysisSink, AnalyzeReport},
    extract::{insert_signals, Signal},
    hash::ContentHash,
    library::Library,
    preset::SeedNode,
    thumbs::{Cached, Generated, RenderConfig, ThumbSize, ThumbSource, Thumbs},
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

/// How to run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderOptions {
    /// Ask again even when an answer is saved (and replace it).
    #[serde(default)]
    pub refresh: bool,
}

/// "Don't know" answers are asked again after this many days.
pub const EMPTY_ANSWER_DAYS: i64 = 30;
/// A provider is not asked again in a run after this many timeouts in a row.
pub const MAX_TIMEOUTS_IN_A_ROW: usize = 3;
/// The message of a request stopped because the run is stopping.
pub(crate) const STOPPED: &str = "stopped (cancelled)";

/// Stage of a provider run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderPhase {
    /// Asking `provider`; `done`/`total` count its files.
    Asking,
    /// Re-running analysis with the new signals.
    Analyzing,
    /// Downloading covers from `provider` for books without one of their own;
    /// `done`/`total` count the candidates.
    Covers,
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
    /// Online covers downloaded now (for files without a cover of their own).
    pub covers: usize,
    /// Why it was not asked about the remaining files (repeated timeouts).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped: Option<String>,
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
pub(crate) struct Target {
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
    options: &ProviderOptions,
    sink: &dyn ProviderSink,
    cancel: &AtomicBool,
) -> Result<ProviderReport> {
    let mut report = ProviderReport::default();
    let root = library.root().to_owned();
    let (_, all) = entries(&root)?;
    let library_id = library.config().id.clone();
    let root_key = super::root_key(&root);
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
            .is_approved(&library_id, &entry.id, &root_key, &entry.config_hash)?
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

    let thumbs = library.thumbs();
    let mut touched: HashSet<ContentHash> = HashSet::new();
    let mut answered: HashSet<ContentHash> = HashSet::new();
    for (provider, config_hash, limit) in &providers {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        let mut covers: Vec<(ContentHash, String)> = Vec::new();
        let mut stats = run_one(
            library.catalog_mut().conn_mut(),
            renderer.as_ref(),
            provider.as_ref(),
            config_hash,
            *limit,
            &targets,
            &hint,
            &levels,
            options.refresh,
            sink,
            cancel,
            &mut report.failures,
            &mut touched,
            &mut answered,
            &mut covers,
        )?;
        if !covers.is_empty() && !cancel.load(Ordering::Relaxed) {
            fetch_covers(
                provider.as_ref(),
                &thumbs,
                &targets,
                &covers,
                options.refresh,
                sink,
                cancel,
                &mut stats,
                &mut report.failures,
            );
        }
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

/// The request about `target`, without its text (added by the worker that sends it:
/// reading the file is the expensive part, and the text follows from the content the
/// cache is keyed by anyway).
pub(crate) fn request_for(target: &Target, hint: &LibraryHint, wants: Wants) -> TagRequest {
    let name = target
        .path
        .rsplit('/')
        .next()
        .unwrap_or(&target.path)
        .to_owned();
    TagRequest {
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
        text: None,
    }
}

/// The cache key's request part (review P9): what the answer depends on besides the
/// content. By default the request with its library-relative path, without
/// `library.known` (it changes with every new name and only steers spelling) and
/// without the text (it follows from the content).
fn request_key(provider: &dyn TagProvider, request: &TagRequest, rel_path: &str) -> String {
    let input = provider.cache_input(request).unwrap_or_else(|| {
        let mut plain = request.clone();
        plain.path = rel_path.to_owned();
        plain.library.known.clear();
        plain.text = None;
        serde_json::to_string(&plain).expect("request serializes")
    });
    let hash = blake3::hash(input.as_bytes()).to_hex();
    format!("r:{}", &hash[..32])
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
    refresh: bool,
    sink: &dyn ProviderSink,
    cancel: &AtomicBool,
    failures: &mut Vec<ProviderFailure>,
    touched: &mut HashSet<ContentHash>,
    answered: &mut HashSet<ContentHash>,
    covers: &mut Vec<(ContentHash, String)>,
) -> Result<ProviderRunStats> {
    let fetches_covers = provider.fetches_covers();
    let mut note_cover = |hash: ContentHash, response: &TagResponse| {
        if let Some(reference) = response.cover.as_ref().filter(|_| fetches_covers) {
            covers.push((hash, reference.clone()));
        }
    };
    let id = provider.id().to_owned();
    let mut stats = ProviderRunStats {
        id: id.clone(),
        ..ProviderRunStats::default()
    };
    let source = format!("{}{id}", crate::analyze::PROVIDER_PREFIX);
    let wants = provider.wants();
    // (target, request without text, cache key)
    let mut todo: Vec<(&Target, TagRequest, String)> = Vec::new();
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
        let request = request_for(target, hint, wants);
        let key = format!(
            "{config_hash}|{}",
            request_key(provider, &request, &target.path)
        );
        let hit = if refresh {
            None
        } else {
            cached(conn, target.hash, &id, provider.version(), &key)?
        };
        match hit {
            Some(response) => {
                stats.cached += 1;
                stats.tags += response.tags.len();
                note_cover(target.hash, &response);
                if has_answer(&response) {
                    answered.insert(target.hash);
                }
                if apply(conn, target.hash, &source, &response, levels)? {
                    touched.insert(target.hash);
                }
            }
            None => todo.push((target, request, key)),
        }
    }
    let total = todo.len() as u64;
    if todo.is_empty() {
        return Ok(stats);
    }
    let workers = limit.clamp(1, todo.len());
    let next = AtomicUsize::new(0);
    // Set on cancel or after repeated timeouts: workers take no new file, and a running
    // command is stopped.
    let halt = AtomicBool::new(false);
    let (tx, rx) = mpsc::channel::<(usize, Result<TagResponse>)>();
    std::thread::scope(|scope| -> Result<()> {
        for _ in 0..workers {
            let tx = tx.clone();
            let (next, todo, halt) = (&next, &todo, &halt);
            scope.spawn(move || loop {
                if halt.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                    return;
                }
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some((target, request, _)) = todo.get(index) else {
                    return;
                };
                let mut request = request.clone();
                // The one place a look-up reads the file's bytes.
                request.text =
                    text::excerpt(&target.abs, &target.media_type, wants.text_chars, renderer);
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    provider.tag_until(&request, halt)
                }))
                .unwrap_or_else(|_| Err(crate::Error::Provider("the provider panicked".into())));
                if tx.send((index, result)).is_err() {
                    return;
                }
            });
        }
        drop(tx);
        let mut done = 0u64;
        let mut timeouts_in_a_row = 0usize;
        loop {
            let (index, result) = match rx.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok(message) => message,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if cancel.load(Ordering::Relaxed) {
                        halt.store(true, Ordering::Relaxed);
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            done += 1;
            let (target, _, key) = &todo[index];
            sink.progress(ProviderProgress {
                phase: ProviderPhase::Asking,
                provider: id.clone(),
                done,
                total,
                current_path: Some(target.path.clone()),
            });
            match result {
                Ok(response) => {
                    timeouts_in_a_row = 0;
                    stats.asked += 1;
                    stats.tags += response.tags.len();
                    if has_answer(&response) {
                        answered.insert(target.hash);
                    }
                    store(conn, target.hash, &id, provider.version(), key, &response)?;
                    note_cover(target.hash, &response);
                    if apply(conn, target.hash, &source, &response, levels)? {
                        touched.insert(target.hash);
                    }
                }
                // Stopped on purpose (cancel, or after repeated timeouts): not a failure
                // of this file, which is simply asked next time.
                Err(e) if halt.load(Ordering::Relaxed) && e.to_string().contains(STOPPED) => {}
                Err(e) => {
                    stats.asked += 1;
                    stats.failed += 1;
                    if super::is_timeout(&e) {
                        timeouts_in_a_row += 1;
                    } else {
                        timeouts_in_a_row = 0;
                    }
                    tracing::debug!(provider = %id, path = %target.path, %e, "provider failed");
                    if failures.len() < MAX_REPORTED_FAILURES {
                        failures.push(ProviderFailure {
                            provider: id.clone(),
                            path: target.path.clone(),
                            message: e.to_string(),
                        });
                    }
                    if timeouts_in_a_row >= MAX_TIMEOUTS_IN_A_ROW
                        && stats.stopped.is_none()
                        && !cancel.load(Ordering::Relaxed)
                    {
                        let why = format!(
                            "stopped asking after {MAX_TIMEOUTS_IN_A_ROW} timeouts in a row"
                        );
                        if failures.len() < MAX_REPORTED_FAILURES {
                            failures.push(ProviderFailure {
                                provider: id.clone(),
                                path: String::new(),
                                message: why.clone(),
                            });
                        }
                        stats.stopped = Some(why);
                        halt.store(true, Ordering::Relaxed);
                    }
                }
            }
        }
        Ok(())
    })?;
    Ok(stats)
}

/// Download online covers for the answered files that have no cover of their own
/// (design §3, Thumbnails): the file's thumbnail is generated first when it is not
/// known yet, and only a `.none` result ("no readable cover") asks the provider. A
/// cached online cover is kept unless `refresh`. Failures are reported per file and
/// never stop the run; the answers themselves are already saved.
#[allow(clippy::too_many_arguments)]
fn fetch_covers(
    provider: &dyn TagProvider,
    thumbs: &Thumbs,
    targets: &[Target],
    covers: &[(ContentHash, String)],
    refresh: bool,
    sink: &dyn ProviderSink,
    cancel: &AtomicBool,
    stats: &mut ProviderRunStats,
    failures: &mut Vec<ProviderFailure>,
) {
    let id = provider.id().to_owned();
    let mut seen: HashSet<ContentHash> = HashSet::new();
    let todo: Vec<(&Target, &str)> = covers
        .iter()
        .filter(|(hash, _)| seen.insert(*hash))
        .filter(|(hash, _)| refresh || thumbs.lookup_online(hash, ThumbSize::Small).is_none())
        .filter_map(|(hash, reference)| {
            let target = targets.iter().find(|t| t.hash == *hash)?;
            Some((target, reference.as_str()))
        })
        .collect();
    let total = todo.len() as u64;
    for (done, (target, reference)) in todo.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        sink.progress(ProviderProgress {
            phase: ProviderPhase::Covers,
            provider: id.clone(),
            done: done as u64,
            total,
            current_path: Some(target.path.clone()),
        });
        let mut fail = |message: String| {
            tracing::debug!(provider = %id, path = %target.path, %message, "cover not fetched");
            if failures.len() < MAX_REPORTED_FAILURES {
                failures.push(ProviderFailure {
                    provider: id.clone(),
                    path: target.path.clone(),
                    message,
                });
            }
        };
        // Fallback only: the file's own cover always wins.
        let own = match thumbs.lookup(&target.hash, ThumbSize::Small) {
            Cached::Unknown => {
                let source = ThumbSource {
                    hash: target.hash,
                    media_type: target.media_type.clone(),
                    size: std::fs::metadata(&target.abs).map_or(0, |m| m.len()),
                    path: target.abs.clone(),
                };
                match thumbs.generate(&source) {
                    Ok(Generated::Written) => true,
                    Ok(Generated::NoCover) => false,
                    // Unreadable right now: whether it has a cover is unknown.
                    Err(_) => continue,
                }
            }
            Cached::Hit(_) => true,
            Cached::NoCover => false,
        };
        if own {
            continue;
        }
        match provider.cover(reference) {
            Ok(Some(bytes)) => match thumbs.store_online(&target.hash, &bytes) {
                Ok(()) => stats.covers += 1,
                Err(e) => fail(format!("cover: {e}")),
            },
            Ok(None) => {}
            Err(e) => fail(format!("cover: {e}")),
        }
    }
}

/// A saved answer for the cache key `key`; a "don't know" answer older than
/// [`EMPTY_ANSWER_DAYS`] counts as none (asked again).
fn cached(
    conn: &Connection,
    hash: ContentHash,
    provider: &str,
    version: &str,
    key: &str,
) -> Result<Option<TagResponse>> {
    let row: Option<(String, i64)> = conn
        .prepare_cached(
            "SELECT response, created FROM provider_cache
             WHERE hash = ?1 AND provider = ?2 AND version = ?3 AND config = ?4",
        )?
        .query_row(params![hash, provider, version, key], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let Some((text, created)) = row else {
        return Ok(None);
    };
    // An unreadable cached answer is asked again.
    let Ok(response) = TagResponse::from_json(&text) else {
        return Ok(None);
    };
    let stale = crate::journal::unix_now() - created > EMPTY_ANSWER_DAYS * 24 * 60 * 60;
    if !has_answer(&response) && stale {
        return Ok(None);
    }
    Ok(Some(response))
}

/// Save an answer under the cache key `key` (config hash and request inputs, stored in
/// the `config` column).
fn store(
    conn: &Connection,
    hash: ContentHash,
    provider: &str,
    version: &str,
    key: &str,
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
        key,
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
    // The main file's own signals, and those of an `.nfo` that belongs to it.
    let mut signal_stmt = conn.prepare_cached(
        "SELECT source, key, value FROM signals
         WHERE hash = ?1 AND source NOT LIKE 'provider:%'
            OR source = 'nfo' AND hash IN (SELECT hash FROM blobs WHERE item_id = ?2)
         ORDER BY hash != ?1, rowid",
    )?;
    let mut targets: Vec<Target> = Vec::new();
    let mut last_item = None;
    for (item, hash, media_type, path, disk_path) in rows {
        if last_item == Some(item) {
            continue; // only the item's main file
        }
        last_item = Some(item);
        let signals = signal_stmt
            .query_map(params![hash, item], |r| {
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

    /// Review P7: everything a request carries is named in the consent text, and the
    /// consent text names nothing that is not sent.
    #[test]
    fn consent_text_names_every_field_sent() {
        use crate::providers::{field_text, request_fields};
        let target = Target {
            hash: ContentHash([7; 32]),
            media_type: "application/pdf".into(),
            path: "Downloads/a.pdf".into(),
            abs: PathBuf::from("/lib/Downloads/a.pdf"),
            signals: vec![RequestSignal {
                key: "title".into(),
                value: "A".into(),
                source: "user".into(),
            }],
        };
        let hint = LibraryHint {
            kind: "books".into(),
            levels: vec!["author".into()],
            known: [("author".to_owned(), vec!["Someone".to_owned()])].into(),
        };
        for wants in [
            Wants {
                absolute_path: true,
                text_chars: 4000,
                known: true,
            },
            Wants::default(),
        ] {
            let mut request = request_for(&target, &hint, wants);
            if wants.text_chars > 0 {
                request.text = Some("text".into()); // the worker adds it
            }
            let json = serde_json::to_value(&request).unwrap();
            let mut sent: Vec<String> = Vec::new();
            for (key, value) in json.as_object().unwrap() {
                match (key.as_str(), value) {
                    ("library", serde_json::Value::Object(inner)) => {
                        sent.extend(inner.keys().map(|k| format!("library.{k}")));
                    }
                    _ => sent.push(key.clone()),
                }
            }
            let named = request_fields(wants);
            sent.sort();
            let mut listed: Vec<String> = named.iter().map(|s| (*s).to_owned()).collect();
            listed.sort();
            assert_eq!(sent, listed, "{wants:?}");
            for field in named {
                assert!(field_text(field, wants).is_some(), "{field}");
            }
        }
    }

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
            cover: Some("123".into()),
        };
        let signals = signals_of("provider:x", &response, &levels);
        let get = |key: &str| signals.iter().find(|s| s.key == key).unwrap();
        assert_eq!(get("edition").confidence, MAX_TAG_CONFIDENCE);
        assert_eq!(get("system").value, "D&D");
        assert_eq!(get("year").confidence, FIELD_CONFIDENCE);
        // A cover reference is not evidence.
        assert!(signals.iter().all(|s| s.key != "cover" && s.value != "123"));
    }
}
