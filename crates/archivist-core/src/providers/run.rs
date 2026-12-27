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
//!
//! **Models last.** An AI model is asked only about what is still unknown when everyone
//! else was asked ([`Run::ask_models`]), and what it says is taken back to the services: a
//! match there replaces the model's answer.

use super::{
    build, entries, text, LibraryHint, ProviderEnv, RequestSignal, Subject, TagProvider,
    TagRequest, TagResponse, Wants, SOURCE_HINT,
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
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    panic::{catch_unwind, AssertUnwindSafe},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc, Arc, Mutex, OnceLock,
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
    /// Every file was asked about; the rest of the covers from `provider` (for files
    /// without one of their own) are still being downloaded. `done`/`total` count the
    /// candidates, those downloaded while asking included.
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
    /// The file with this content has a cover now, downloaded or its own (default:
    /// ignored). Comes while other files are still being asked about.
    fn cover(&self, hash: &ContentHash) {
        let _ = hash;
    }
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
#[derive(Debug, Clone)]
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
/// What a model is less sure of is no name to ask a service about.
const MIN_HINT_CONFIDENCE: f64 = 0.5;
/// The highest confidence of a service's answer about what a model named: the service has
/// such a thing, but whether the file is it is the model's guess.
const HINTED_CONFIDENCE: f64 = 0.7;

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
    let roots = library.roots().clone();
    let (_, all) = entries(&root)?;
    let library_id = library.config().id.clone();
    let root_key = super::root_key(&root);
    let kind = library.config().kind.clone();
    let levels = library.config().schema.node_levels();

    // Approved, enabled, valid providers, in order. Only the approval store grants
    // permission; `enabled` alone never does.
    let mut providers: Vec<Approved> = Vec::new();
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
        providers.push(Approved {
            provider: build(&root, &kind, &levels, env, entry, parsed)?,
            config_hash: entry.config_hash.clone(),
            limit: parsed.concurrency(),
        });
    }
    if providers.is_empty() {
        return Ok(report);
    }

    // Signals must be current (cheap when they are).
    let renderer = library.renderer().cloned();
    let extract = crate::extract::run(
        library.catalog_mut(),
        &roots,
        renderer.as_ref(),
        &Quiet,
        cancel,
    )?;
    if extract.cancelled {
        report.cancelled = true;
        return Ok(report);
    }
    let targets = load_targets(library.catalog().conn(), &roots, scope)?;
    report.items = targets.len();
    let hint = LibraryHint {
        kind: kind.clone(),
        levels: levels.clone(),
        known: known_names(library.catalog().conn(), &levels, &library.seed())?,
    };

    let thumbs = library.thumbs();
    let mut run = Run {
        renderer: renderer.as_ref(),
        thumbs: &thumbs,
        hint: &hint,
        levels: &levels,
        refresh: options.refresh,
        sink,
        cancel,
        report: &mut report,
        found: Found::default(),
    };
    let (models, services): (Vec<Approved>, Vec<Approved>) =
        providers.into_iter().partition(|p| p.provider.is_model());
    let conn = library.catalog_mut().conn_mut();
    for service in &services {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        run.ask(conn, service, &targets, None)?;
    }
    if !models.is_empty() && !cancel.load(Ordering::Relaxed) {
        run.ask_models(conn, &services, &models, &targets, scope)?;
    }
    let Found {
        touched, answered, ..
    } = run.found;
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

/// A provider that may run, how its answers are cached and how many files it takes at once.
struct Approved {
    provider: Box<dyn TagProvider>,
    config_hash: String,
    limit: usize,
}

/// What a run learned about the files so far.
#[derive(Default)]
struct Found {
    /// Whose signals changed.
    touched: HashSet<ContentHash>,
    /// Someone had an answer.
    answered: HashSet<ContentHash>,
    /// The library's levels a service named, for the files it knows.
    matched: HashMap<ContentHash, BTreeSet<String>>,
    /// Not answered by a service it was asked (an error): unknown whether it knows them.
    open: HashSet<ContentHash>,
}

struct Run<'a> {
    renderer: Option<&'a RenderConfig>,
    thumbs: &'a Thumbs,
    hint: &'a LibraryHint,
    levels: &'a [String],
    refresh: bool,
    sink: &'a dyn ProviderSink,
    cancel: &'a AtomicBool,
    report: &'a mut ProviderReport,
    found: Found,
}

/// Files that are one question to a model.
struct Group<'a> {
    targets: Vec<&'a Target>,
    subject: Subject,
    /// Who answered, and what.
    answer: Option<(&'a str, TagResponse)>,
}

impl Group<'_> {
    /// The model's answer for the `n`th file: all of it for the one it was asked about.
    fn answer_for(&self, n: usize) -> Option<TagResponse> {
        let (_, answer) = self.answer.as_ref()?;
        let mut answer = answer.clone();
        if n > 0 {
            let shared = self.subject.shared;
            answer.tags.retain(|t| shared.contains(&t.kind.as_str()));
            answer.fields.retain(|k, _| shared.contains(&k.as_str()));
        }
        Some(answer)
    }
}

impl Run<'_> {
    /// Ask one provider about `targets`. With `answers`, what it says is put there
    /// instead of into the catalog's signals.
    fn ask(
        &mut self,
        conn: &mut Connection,
        asked: &Approved,
        targets: &[Target],
        answers: Option<&mut HashMap<ContentHash, TagResponse>>,
    ) -> Result<()> {
        let provider = asked.provider.as_ref();
        let by_hash: HashMap<ContentHash, &Target> = targets.iter().map(|t| (t.hash, t)).collect();
        // Covers are downloaded alongside the questions, by threads of their own.
        let fetcher = CoverFetcher::new(provider, self.thumbs, self.sink, self.cancel);
        let (queue, waiting) = mpsc::channel::<(&Target, String)>();
        let waiting = Mutex::new(waiting);
        let mut stats = std::thread::scope(|scope| {
            if provider.fetches_covers() {
                for _ in 0..asked.limit.max(1) {
                    scope.spawn(|| fetcher.work(&waiting));
                }
            }
            let mut note_cover = |hash: ContentHash, reference: &str| {
                let kept =
                    !self.refresh && self.thumbs.lookup_online(&hash, ThumbSize::Small).is_some();
                if let Some(target) = by_hash.get(&hash).filter(|_| !kept) {
                    fetcher.queued.fetch_add(1, Ordering::Relaxed);
                    let _ = queue.send((*target, reference.to_owned()));
                }
            };
            let stats = run_one(
                conn,
                self.renderer,
                provider,
                &asked.config_hash,
                asked.limit,
                targets,
                self.hint,
                self.levels,
                self.refresh,
                self.sink,
                self.cancel,
                &mut self.report.failures,
                &mut self.found,
                answers,
                &mut note_cover,
            );
            fetcher.asked.store(true, Ordering::Relaxed);
            fetcher.abandoned.store(stats.is_err(), Ordering::Relaxed);
            // The workers finish what is queued, then stop.
            drop(queue);
            stats
        })?;
        stats.covers = fetcher.stored.load(Ordering::Relaxed);
        let failed = fetcher
            .failures
            .into_inner()
            .unwrap_or_else(|e| e.into_inner());
        let room = MAX_REPORTED_FAILURES.saturating_sub(self.report.failures.len());
        self.report.failures.extend(failed.into_iter().take(room));
        match self.report.providers.iter_mut().find(|p| p.id == stats.id) {
            // Asked a second time, with what a model said.
            Some(first) => {
                first.asked += stats.asked;
                first.cached += stats.cached;
                first.failed += stats.failed;
                first.tags += stats.tags;
                first.covers += stats.covers;
                first.stopped = first.stopped.take().or(stats.stopped);
            }
            None => self.report.providers.push(stats),
        }
        Ok(())
    }

    /// Ask the models about what the services don't know, then the services once more
    /// about what the models say it is. A match is saved as the service's answer, so the
    /// model isn't needed again; without one the model's answer is what there is.
    ///
    /// In a library no service knows (game books), "don't know" means that Archivist
    /// itself is not sure where the item belongs, unless the user picked the items.
    fn ask_models(
        &mut self,
        conn: &mut Connection,
        services: &[Approved],
        models: &[Approved],
        targets: &[Target],
        scope: &ProviderScope,
    ) -> Result<()> {
        let services: Vec<&Approved> = services
            .iter()
            .filter(|s| s.provider.identifies(self.levels))
            .collect();
        let settled = if services.is_empty() && !matches!(scope, ProviderScope::Items(_)) {
            settled(conn)?
        } else {
            HashSet::new()
        };
        let mut groups: Vec<Group> = Vec::new();
        let mut by_key: HashMap<String, usize> = HashMap::new();
        let mut seen = HashSet::new();
        for target in targets {
            let known = self.found.matched.contains_key(&target.hash)
                || self.found.open.contains(&target.hash)
                || settled.contains(&target.hash);
            if known || !seen.insert(target.hash) {
                continue;
            }
            let request = request_for(target, self.hint, Wants::default());
            let subject = if services.is_empty() {
                Subject::only(&request)
            } else {
                match services.iter().find_map(|s| s.provider.subject(&request)) {
                    Some(subject) => subject,
                    None => continue,
                }
            };
            match by_key.get(&subject.key) {
                Some(&at) => groups[at].targets.push(target),
                None => {
                    by_key.insert(subject.key.clone(), groups.len());
                    groups.push(Group {
                        targets: vec![target],
                        subject,
                        answer: None,
                    });
                }
            }
        }
        for model in models {
            let asked: Vec<Target> = groups
                .iter()
                .filter(|g| g.answer.is_none())
                .map(|g| g.targets[0].clone())
                .collect();
            if asked.is_empty() || self.cancel.load(Ordering::Relaxed) {
                break;
            }
            let mut answers = HashMap::new();
            self.ask(conn, model, &asked, Some(&mut answers))?;
            for group in groups.iter_mut().filter(|g| g.answer.is_none()) {
                if let Some(answer) = answers.remove(&group.targets[0].hash) {
                    group.answer = Some((model.provider.id(), answer));
                }
            }
        }

        let hinted: Vec<Target> = groups
            .iter()
            .flat_map(|g| g.targets.iter().enumerate().map(move |(n, t)| (g, n, t)))
            .filter_map(|(group, n, target)| {
                let mut answer = group.answer_for(n)?;
                answer.tags.retain(|t| t.confidence >= MIN_HINT_CONFIDENCE);
                let said = signals_of(SOURCE_HINT, &answer, self.levels);
                if said.is_empty() {
                    return None;
                }
                let mut target = (*target).clone();
                target
                    .signals
                    .extend(said.into_iter().map(|s| RequestSignal {
                        key: s.key,
                        value: s.value,
                        source: s.source,
                    }));
                Some(target)
            })
            .collect();
        for service in services {
            let stopped = self
                .report
                .providers
                .iter()
                .any(|p| p.id == service.provider.id() && p.stopped.is_some());
            if !hinted.is_empty() && !stopped && !self.cancel.load(Ordering::Relaxed) {
                self.ask(conn, service, &hinted, None)?;
            }
        }

        for group in &groups {
            for (n, target) in group.targets.iter().enumerate() {
                let (Some((model, _)), Some(mut answer)) = (&group.answer, group.answer_for(n))
                else {
                    continue;
                };
                if let Some(named) = self.found.matched.get(&target.hash) {
                    // The service knows better; the model fills in the levels it left out.
                    answer
                        .tags
                        .retain(|t| self.levels.contains(&t.kind) && !named.contains(&t.kind));
                    for tag in &mut answer.tags {
                        tag.parent = None;
                    }
                    answer.fields.clear();
                }
                if has_answer(&answer) {
                    self.found.answered.insert(target.hash);
                }
                let source = format!("{}{model}", crate::analyze::PROVIDER_PREFIX);
                if apply(conn, target.hash, &source, &answer, self.levels)? {
                    self.found.touched.insert(target.hash);
                }
            }
        }
        Ok(())
    }
}

/// Files whose item is filed, or that Archivist is sure about.
fn settled(conn: &Connection) -> Result<HashSet<ContentHash>> {
    let hashes = conn
        .prepare(
            "SELECT b.hash FROM blobs b
             JOIN items i ON i.id = b.item_id
             LEFT JOIN suggestions s ON s.item_id = i.id
             WHERE i.assigned_by IS NOT NULL OR (s.confidence >= ?1 AND s.missing IS NULL)",
        )?
        .query_map([crate::analyze::HIGH_CONFIDENCE], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(hashes)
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
    found: &mut Found,
    mut answers: Option<&mut HashMap<ContentHash, TagResponse>>,
    on_cover: &mut dyn FnMut(ContentHash, &str),
) -> Result<ProviderRunStats> {
    let fetches_covers = provider.fetches_covers();
    let mut note_cover = |hash: ContentHash, response: &TagResponse| {
        if let Some(reference) = response.cover.as_ref().filter(|_| fetches_covers) {
            on_cover(hash, reference);
        }
    };
    let id = provider.id().to_owned();
    let mut stats = ProviderRunStats {
        id: id.clone(),
        ..ProviderRunStats::default()
    };
    let source = format!("{}{id}", crate::analyze::PROVIDER_PREFIX);
    let wants = provider.wants();
    let identifies = provider.identifies(levels);
    // An answer arrived, asked now or saved.
    let mut take =
        |conn: &Connection, hash: ContentHash, keys: &Keys, response: TagResponse| -> Result<()> {
            note_cover(hash, &response);
            if has_answer(&response) {
                found.answered.insert(hash);
            }
            let named: BTreeSet<String> = response
                .tags
                .iter()
                .filter(|t| identifies && levels.contains(&t.kind))
                .map(|t| t.kind.clone())
                .collect();
            if !named.is_empty() {
                if let Some(plain) = &keys.plain {
                    save(conn, hash, &id, provider.version(), plain, &response)?;
                }
                found.matched.entry(hash).or_default().extend(named);
            }
            match &mut answers {
                Some(answers) => {
                    if has_answer(&response) {
                        answers.insert(hash, response);
                    }
                }
                None => {
                    if apply(conn, hash, &source, &response, levels)? {
                        found.touched.insert(hash);
                    }
                }
            }
            Ok(())
        };
    // (target, request without text, cache keys)
    let mut todo: Vec<(&Target, TagRequest, Keys)> = Vec::new();
    let mut unanswered: HashSet<ContentHash> = HashSet::new();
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
        let key_of = |request: &TagRequest| {
            let request = request_key(provider, request, &target.path);
            format!("{config_hash}|{request}")
        };
        let key = key_of(&request);
        let hinted = request.signals.iter().any(|s| s.source == SOURCE_HINT);
        let unknown = provider.unknown_key(&request);
        let keys = Keys {
            unknown: (!unknown.is_empty()).then(|| format!("{key}|{unknown}")),
            plain: hinted.then(|| {
                let mut plain = request.clone();
                plain.signals.retain(|s| s.source != SOURCE_HINT);
                key_of(&plain)
            }),
            answer: key,
        };
        let hit = if refresh {
            None
        } else {
            cached(conn, target.hash, &id, provider.version(), &keys)?
        };
        match hit {
            Some(response) => {
                stats.cached += 1;
                stats.tags += response.tags.len();
                take(conn, target.hash, &keys, response)?;
            }
            None => {
                unanswered.insert(target.hash);
                todo.push((target, request, keys));
            }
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
            let (target, _, keys) = &todo[index];
            sink.progress(ProviderProgress {
                phase: ProviderPhase::Asking,
                provider: id.clone(),
                done,
                total,
                current_path: Some(target.path.clone()),
            });
            match result {
                Ok(mut response) => {
                    timeouts_in_a_row = 0;
                    stats.asked += 1;
                    stats.tags += response.tags.len();
                    if keys.plain.is_some() {
                        for tag in &mut response.tags {
                            tag.confidence = tag.confidence.min(HINTED_CONFIDENCE);
                        }
                    }
                    store(conn, target.hash, &id, provider.version(), keys, &response)?;
                    unanswered.remove(&target.hash);
                    take(conn, target.hash, keys, response)?;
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
    if identifies {
        found.open.extend(unanswered);
    }
    Ok(stats)
}

/// Cover images kept while a run downloads them: the episodes of a season share a poster.
const SHARED_IMAGES: usize = 32;

/// One downloaded image (or why there is none), fetched once by whoever asks first.
type SharedImage = Arc<OnceLock<std::result::Result<Option<Vec<u8>>, String>>>;

/// Downloads online covers while the provider is still being asked, so they show up as
/// they arrive (design §3, Thumbnails). Only for answered files that have no cover of
/// their own: the file's thumbnail is generated first when it is not known yet, and only
/// a `.none` result ("no readable cover") asks the provider. A cached online cover is
/// kept unless the run refreshes. Failures are reported per file and never stop the run;
/// the answers themselves are already saved.
struct CoverFetcher<'a> {
    provider: &'a dyn TagProvider,
    thumbs: &'a Thumbs,
    sink: &'a dyn ProviderSink,
    cancel: &'a AtomicBool,
    /// The run failed: take no further cover.
    abandoned: AtomicBool,
    /// Every question is answered: covers are what the run waits for, so they report
    /// the progress (until then the questions do).
    asked: AtomicBool,
    queued: AtomicU64,
    done: AtomicU64,
    stored: AtomicUsize,
    images: Mutex<VecDeque<(String, SharedImage)>>,
    failures: Mutex<Vec<ProviderFailure>>,
}

impl<'a> CoverFetcher<'a> {
    fn new(
        provider: &'a dyn TagProvider,
        thumbs: &'a Thumbs,
        sink: &'a dyn ProviderSink,
        cancel: &'a AtomicBool,
    ) -> CoverFetcher<'a> {
        CoverFetcher {
            provider,
            thumbs,
            sink,
            cancel,
            abandoned: AtomicBool::new(false),
            asked: AtomicBool::new(false),
            queued: AtomicU64::new(0),
            done: AtomicU64::new(0),
            stored: AtomicUsize::new(0),
            images: Mutex::new(VecDeque::new()),
            failures: Mutex::new(Vec::new()),
        }
    }

    /// Take covers from `queue` until it is closed and empty (one worker thread).
    fn work(&self, queue: &Mutex<mpsc::Receiver<(&Target, String)>>) {
        loop {
            let next = queue.lock().unwrap_or_else(|e| e.into_inner()).recv();
            let Ok((target, reference)) = next else {
                return;
            };
            if self.cancel.load(Ordering::Relaxed) || self.abandoned.load(Ordering::Relaxed) {
                return;
            }
            // A panic (an image decoder) costs this cover, not the run.
            let shown =
                catch_unwind(AssertUnwindSafe(|| self.fetch(target, &reference))).unwrap_or(false);
            let done = self.done.fetch_add(1, Ordering::Relaxed) + 1;
            if shown {
                self.sink.cover(&target.hash);
            }
            if self.asked.load(Ordering::Relaxed) {
                self.sink.progress(ProviderProgress {
                    phase: ProviderPhase::Covers,
                    provider: self.provider.id().to_owned(),
                    done,
                    total: self.queued.load(Ordering::Relaxed),
                    current_path: Some(target.path.clone()),
                });
            }
        }
    }

    /// Whether `target` has a cover now that it did not have before.
    fn fetch(&self, target: &Target, reference: &str) -> bool {
        // Fallback only: the file's own cover always wins.
        match self.thumbs.lookup(&target.hash, ThumbSize::Small) {
            Cached::Unknown => {
                let source = ThumbSource {
                    hash: target.hash,
                    media_type: target.media_type.clone(),
                    size: std::fs::metadata(&target.abs).map_or(0, |m| m.len()),
                    path: target.abs.clone(),
                };
                match self.thumbs.generate(&source) {
                    Ok(Generated::Written) => return true,
                    Ok(Generated::NoCover) => {}
                    // Unreadable right now: whether it has a cover is unknown.
                    Err(_) => return false,
                }
            }
            Cached::Hit(_) => return false,
            Cached::NoCover => {}
        }
        let image = self.image(reference);
        let image = image.get_or_init(|| self.provider.cover(reference).map_err(|e| e.to_string()));
        let stored = match image {
            Ok(Some(bytes)) => self
                .thumbs
                .store_online(&target.hash, bytes)
                .map_err(|e| e.to_string()),
            Ok(None) => return false,
            Err(e) => Err(e.clone()),
        };
        match stored {
            Ok(()) => {
                self.stored.fetch_add(1, Ordering::Relaxed);
                true
            }
            Err(message) => {
                tracing::debug!(provider = %self.provider.id(), path = %target.path, %message, "cover not fetched");
                let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
                if failures.len() < MAX_REPORTED_FAILURES {
                    failures.push(ProviderFailure {
                        provider: self.provider.id().to_owned(),
                        path: target.path.clone(),
                        message: format!("cover: {message}"),
                    });
                }
                false
            }
        }
    }

    /// The slot of the image `reference` names, among the last [`SHARED_IMAGES`].
    fn image(&self, reference: &str) -> SharedImage {
        let mut images = self.images.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, image)) = images.iter().find(|(name, _)| name == reference) {
            return image.clone();
        }
        if images.len() >= SHARED_IMAGES {
            images.pop_front();
        }
        let image = SharedImage::default();
        images.push_back((reference.to_owned(), image.clone()));
        image
    }
}

/// Where answers about one request are cached.
struct Keys {
    answer: String,
    /// For a file a model named: the key of the question without that, which a match
    /// answers too.
    plain: Option<String>,
    /// For "don't know" answers, when they depend on more ([`TagProvider::unknown_key`]).
    unknown: Option<String>,
}

/// The saved answer for `keys`: one that says something, else a "don't know" that still
/// counts.
fn cached(
    conn: &Connection,
    hash: ContentHash,
    provider: &str,
    version: &str,
    keys: &Keys,
) -> Result<Option<TagResponse>> {
    let answer = cached_at(conn, hash, provider, version, &keys.answer)?;
    match &keys.unknown {
        Some(unknown) if !answer.as_ref().is_some_and(has_answer) => {
            cached_at(conn, hash, provider, version, unknown)
        }
        _ => Ok(answer),
    }
}

/// The answer saved under the cache key `key`; a "don't know" answer older than
/// [`EMPTY_ANSWER_DAYS`] counts as none (asked again).
fn cached_at(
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

/// Save an answer under its cache key (config hash and request inputs, stored in the
/// `config` column).
fn store(
    conn: &Connection,
    hash: ContentHash,
    provider: &str,
    version: &str,
    keys: &Keys,
    response: &TagResponse,
) -> Result<()> {
    let key = match &keys.unknown {
        Some(unknown) if !has_answer(response) => {
            // It replaces what was known before (a refresh).
            conn.prepare_cached(
                "DELETE FROM provider_cache
                 WHERE hash = ?1 AND provider = ?2 AND version = ?3 AND config = ?4",
            )?
            .execute(params![hash, provider, version, keys.answer])?;
            unknown
        }
        _ => &keys.answer,
    };
    save(conn, hash, provider, version, key, response)
}

fn save(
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
    roots: &crate::folders::Roots,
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
            abs: crate::filing::fsops::abs_path(roots, disk_path.as_deref().unwrap_or(&path)),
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
