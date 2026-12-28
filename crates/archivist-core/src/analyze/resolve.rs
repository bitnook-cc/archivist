//! Resolving an item's candidates into a path of ontology nodes, top level first.
//!
//! At each level the candidates are matched against the children of the node chosen
//! one level up (exact alias, seed template, then fuzzy), grouped by target, and
//! scored: evidence from different sources combines as a noisy-or, a match to a known
//! node adds a bonus, and a strong competing target lowers the confidence. Unmatched
//! values become new proposed nodes, so similar values across items cluster into one
//! node (later values fuzzy-match the node the first one created).

use super::{
    evidence::{Cand, CandValue, Evidence},
    vocab::{Match, Status, Target, Vocab},
};
use crate::{
    ontology::normalize::{normalize_text, similarity},
    video::{MOVIE, SEASON, SHOW},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Extra evidence credited when a value matches a node that is already known.
const KNOWN_BONUS: f64 = 0.4;
/// Below this score a level is treated as unknown.
const MIN_SCORE: f64 = 0.35;
/// Confidence charged for an optional level that is missing although the parent has
/// known children there (a D&D book without an edition).
const MISSING_OPTIONAL: f64 = 0.5;
/// Cap on the overall confidence when a required level is missing.
const INCOMPLETE_CAP: f64 = 0.3;
/// Factor applied when the result equals a path the user rejected.
const REJECTED_FACTOR: f64 = 0.3;
/// Highest confidence of a suggestion with no confirmed or seeded node in its path:
/// just below [`super::HIGH_CONFIDENCE`].
const UNKNOWN_PATH_CAP: f64 = 0.79;
/// [`Option_::tier`] of embedded metadata (ComicInfo, OPF) and the user.
const EMBEDDED_TIER: u8 = 3;
/// Highest confidence of a level matched only fuzzily (never bulk-acceptable).
const FUZZY_CAP: f64 = 0.7;
/// Highest confidence a tag provider's value gets unless it names a confirmed or seeded
/// node. With one level at 0.7, the overall confidence (`0.7 min + 0.3 mean`) stays
/// below [`super::HIGH_CONFIDENCE`].
pub(crate) const PROVIDER_CAP: f64 = 0.7;
/// Highest confidence of a level only look-ups name even when it names a confirmed or
/// seeded node (review P6): an LLM is given the library's known names, so echoing one
/// must not file an item at bulk-accept confidence. With such a level at 0.72, the
/// overall confidence stays below [`super::HIGH_CONFIDENCE`] for any realistic number
/// of levels, even when every other level is certain.
pub(crate) const PROVIDER_KNOWN_CAP: f64 = 0.72;
/// Sources that know an item rather than guess from its name: what the file itself says, the
/// user, and services that look titles up. AI models (`provider:<id>` of any other name),
/// folders and file names are guesses however well they read.
const KNOWING: &[&str] = &[
    "user",
    "comicinfo",
    "opf",
    "nfo",
    "provider:tmdb",
    "provider:metron",
    "provider:comicvine",
    "provider:openlibrary",
];
/// How sure a [`KNOWING`] source must be for a match to be accepted by itself: above what a
/// service gets for a title an AI model gave it, or for one of several of the same name.
const KNOWN_FOR_SURE: f64 = 0.8;
/// Signal source prefix of tag providers (`provider:<id>`).
pub(crate) const PROVIDER_PREFIX: &str = "provider:";

/// One piece of evidence behind a suggestion, shown in review as "why".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reason {
    /// Level (node type) the evidence is for.
    pub level: String,
    /// The value as found.
    pub value: String,
    /// `path`, `filename`, `comicinfo`, `opf`, `pdfinfo`, `user`, `inferred`, …
    pub source: String,
    pub confidence: f64,
    /// The value matched known vocabulary (seed or ontology) rather than being a raw
    /// extracted value.
    #[serde(default)]
    pub matched: bool,
    /// For a tag provider's value: the parent it named with it ("Image" for the series
    /// "Fishflies"), so a clue can say "ComicVine says it's “Fishflies” from Image".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

/// The resolution of one item.
#[derive(Debug, Clone)]
pub(crate) struct Outcome {
    pub item_id: i64,
    /// Chosen nodes, outermost first (optional levels may be absent).
    pub path: Vec<usize>,
    pub confidence: f64,
    pub reasons: Vec<Reason>,
    pub fields: Map<String, Value>,
    /// The user rejected exactly this path: write no suggestion (the item stays in
    /// the inbox until new evidence leads elsewhere).
    pub rejected: bool,
    /// The first required level without a value (`publisher` for loose issues of a
    /// series nobody placed yet): the suggestion is incomplete, never confident and
    /// never bulk-accepted.
    pub missing: Option<String>,
    /// A [`KNOWING`] source surely names every level (the season of a show may come from
    /// the name): with a high confidence too, the match needs no review.
    pub known: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Key {
    Node(usize),
    Template(usize),
    /// A new node with this display name.
    New(String),
}

struct Option_ {
    key: Key,
    /// Best confidence per source.
    by_source: BTreeMap<String, f64>,
    quality: f64,
    cands: Vec<(String, String, f64, bool)>, // (value, source, confidence, matched)
    /// Sources that named this level themselves. The others only reached it through a
    /// deeper node analysis proposed (its ancestor), which is no independent evidence:
    /// "Fishflies/" names the series, and the publisher a look-up gave that series
    /// in the previous round must not come back as folder evidence for the publisher.
    direct: std::collections::BTreeSet<String>,
}

impl Option_ {
    /// Strength class of the best source: user > embedded metadata > folders and tag
    /// providers > file names > PDF info and inferences.
    fn tier(&self) -> u8 {
        self.by_source
            .keys()
            .map(|source| match source.as_str() {
                "user" => 4,
                "comicinfo" | "opf" | "nfo" => 3,
                "path" => 2,
                // Tag providers (capped separately, see `ceiling`).
                p if p.starts_with(PROVIDER_PREFIX) => 2,
                "filename" | "filename tag" => 1,
                _ => 0,
            })
            .max()
            .unwrap_or(0)
    }

    /// Strength of this option, for choosing between options.
    fn score(&self, vocab: &Vocab) -> f64 {
        self.score_with(vocab, false)
    }

    /// The most confidence this option may get: a tag provider's word counts fully
    /// only for a confirmed or seeded node; for anything else its confidence is
    /// capped at [`PROVIDER_CAP`] and other items agreeing only through providers earn
    /// no bonus, so provider output alone never makes a suggestion bulk-acceptable
    /// (design §7.1). Ranking uses the uncapped [`Option_::score`].
    fn ceiling(&self, vocab: &Vocab) -> f64 {
        let score = self.score_with(vocab, true);
        // Only look-ups (and what they imply) name this level: however many agree,
        // the level stays at the cap (design §7.1); a known node gets a little more,
        // still never enough for a bulk-acceptable suggestion (review P6).
        let from_providers = self
            .by_source
            .keys()
            .any(|s| s.starts_with(PROVIDER_PREFIX));
        if from_providers && !self.independent() {
            let cap = if self.vouched(vocab) {
                PROVIDER_KNOWN_CAP
            } else {
                PROVIDER_CAP
            };
            score.min(cap)
        } else {
            score
        }
    }

    /// Some source other than a look-up named this level itself.
    fn independent(&self) -> bool {
        self.by_source
            .keys()
            .any(|s| !s.starts_with(PROVIDER_PREFIX) && self.direct.contains(s))
    }

    /// The surest [`KNOWING`] source that named this level itself.
    fn known(&self) -> f64 {
        self.by_source
            .iter()
            .filter(|(s, _)| KNOWING.contains(&s.as_str()) && self.direct.contains(*s))
            .map(|(_, &c)| c)
            .fold(0.0, f64::max)
    }

    /// The option names a confirmed or seeded node (or a seed template).
    fn vouched(&self, vocab: &Vocab) -> bool {
        match &self.key {
            Key::Node(n) => {
                let node = &vocab.nodes[*n];
                node.status == Status::Confirmed || node.seeded
            }
            Key::Template(_) => true,
            Key::New(_) => false,
        }
    }

    fn score_with(&self, vocab: &Vocab, cap_providers: bool) -> f64 {
        let vouched = self.vouched(vocab);
        let capped =
            |source: &str| cap_providers && !vouched && source.starts_with(PROVIDER_PREFIX);
        let combined = 1.0
            - self.by_source.iter().fold(1.0, |acc, (source, c)| {
                let c = if capped(source) {
                    c.min(PROVIDER_CAP)
                } else {
                    *c
                };
                acc * (1.0 - c)
            });
        let mut score = combined * self.quality;
        // Confirmed and seeded nodes are known; a node analysis only proposed is not,
        // even once it is in the catalog (review C2), unless other items of this run
        // agree on it.
        let agreed = matches!(&self.key, Key::Node(n) if vocab.nodes[*n].uses > 0)
            && self.by_source.keys().any(|source| !capped(source));
        if vouched || agreed {
            score += (1.0 - score) * KNOWN_BONUS;
        }
        score
    }
}

#[allow(clippy::too_many_arguments)]
fn add_option(
    options: &mut Vec<Option_>,
    vocab: &Vocab,
    level: usize,
    key: Key,
    quality: f64,
    cand: &Cand,
    conf: f64,
    direct: bool,
) {
    let threshold = vocab.levels[level].fuzzy_threshold();
    let existing = options.iter_mut().find(|o| match (&o.key, &key) {
        (Key::New(a), Key::New(b)) => {
            let (a, b) = (vocab.key(level, a), vocab.key(level, b));
            a == b || threshold.is_some_and(|t| similarity(&a, &b) >= t)
        }
        (a, b) => a == b,
    });
    let option = match existing {
        Some(option) => option,
        None => {
            options.push(Option_ {
                key,
                by_source: BTreeMap::new(),
                quality: 0.0,
                cands: Vec::new(),
                direct: Default::default(),
            });
            options.last_mut().expect("just pushed")
        }
    };
    let entry = option.by_source.entry(cand.source.clone()).or_insert(0.0);
    *entry = entry.max(conf);
    if direct {
        option.direct.insert(cand.source.clone());
    }
    option.quality = option.quality.max(quality);
    option.cands.push((
        cand.raw.clone(),
        cand.source.clone(),
        conf,
        cand.value != CandValue::Text,
    ));
}

/// Where a candidate points at `level` under `parent`.
fn target_of(
    vocab: &Vocab,
    level: usize,
    parent: Option<usize>,
    cand: &Cand,
) -> Option<(Key, f64)> {
    let text = match &cand.value {
        CandValue::Known(Target::Node(n)) if vocab.nodes[*n].parent == parent => {
            if vocab.node_rejected(*n) {
                return None; // a rejected seed name
            }
            return Some((Key::Node(*n), 1.0));
        }
        CandValue::Known(Target::Node(n)) => vocab.nodes[*n].name.clone(),
        CandValue::Text => cand.raw.clone(),
    };
    match vocab.match_text(level, parent, &text) {
        Match::Node(n, q) => Some((Key::Node(n), q)),
        Match::Template(t, q) => Some((Key::Template(t), q)),
        Match::Rejected => None,
        // A name without a matching key could never be matched again (review C17).
        Match::None if vocab.key(level, &text).is_empty() => None,
        Match::None => Some((Key::New(text), 1.0)),
    }
}

/// Resolve one item, creating proposed nodes in `vocab` as needed.
pub(crate) fn resolve(vocab: &mut Vocab, ev: &Evidence) -> Outcome {
    let levels = vocab.levels.len();
    let mut parent: Option<usize> = None;
    let mut path = Vec::new();
    // Per path entry: chosen on evidence other than look-ups (see `Option_::direct`).
    let mut independent = Vec::new();
    // Per path entry: the strongest kind of source that named it (`Option_::tier`).
    let mut tiers = Vec::new();
    // The least sure any level but the season is, going by knowing sources only.
    let mut known = 1.0_f64;
    let mut confs = Vec::new();
    let mut reasons = Vec::new();
    let mut missing = None;
    let type_ids: Vec<String> = vocab.levels.iter().map(|l| l.type_id.clone()).collect();
    let parent_hint = |source: &str, level: usize| {
        ev.parents
            .get(&(source.to_owned(), type_ids[level].clone()))
            .cloned()
    };

    for level in 0..levels {
        let mut options: Vec<Option_> = Vec::new();
        let named_here = ev.cands.iter().any(|c| c.level == level);
        for cand in &ev.cands {
            if cand.level == level {
                if let Some((key, quality)) = target_of(vocab, level, parent, cand) {
                    add_option(
                        &mut options,
                        vocab,
                        level,
                        key,
                        quality,
                        cand,
                        cand.conf,
                        true,
                    );
                }
            } else if cand.level > level {
                // A known deeper node implies its ancestors ("PF2e" → Pathfinder).
                if let CandValue::Known(Target::Node(n)) = cand.value {
                    if let Some(ancestor) = vocab
                        .ancestor_at(n, level)
                        .filter(|&a| !vocab.node_rejected(a))
                    {
                        // Under a node analysis only proposed, the ancestor is a
                        // previous guess (perhaps this item's own look-up answer): it
                        // fills a level nothing names, but never adds to evidence the
                        // item has for that level itself.
                        let vouched = link_vouched(vocab, n, ancestor);
                        if vocab.nodes[ancestor].parent == parent && (vouched || !named_here) {
                            add_option(
                                &mut options,
                                vocab,
                                level,
                                Key::Node(ancestor),
                                1.0,
                                cand,
                                cand.conf * 0.95,
                                vouched,
                            );
                        }
                    }
                }
            }
        }
        if let Some(p) = parent {
            spot_children(vocab, ev, level, p, &mut options);
        }
        if options.is_empty() && level + 1 < levels {
            infer_from_below(vocab, ev, level, parent, &mut options);
        }

        let mut scored: Vec<(f64, usize)> = options
            .iter()
            .enumerate()
            .map(|(i, o)| (o.score(vocab), i))
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let best = scored.first().copied().filter(|(score, i)| {
            let new = matches!(options[*i].key, Key::New(_));
            *score >= if new { MIN_SCORE + 0.05 } else { MIN_SCORE }
        });
        let Some((score, index)) = best else {
            let spec = &vocab.levels[level];
            if spec.optional {
                if vocab.has_vocabulary(level, parent) && parent.is_some() {
                    confs.push(MISSING_OPTIONAL);
                }
                continue;
            }
            missing = Some(spec.type_id.clone());
            // What the deeper levels' evidence says, as clues only (no node is
            // proposed): "The Invisibles" is a series that needs a publisher. The app
            // asks for the missing place; once the user picks it, the other issues
            // follow (`super::refresh`).
            for deeper in level + 1..levels {
                let best = ev
                    .cands
                    .iter()
                    .filter(|c| c.level == deeper && c.source != "inferred")
                    .max_by(|a, b| a.conf.total_cmp(&b.conf));
                if let Some(cand) = best {
                    let value = match &cand.value {
                        CandValue::Known(Target::Node(n)) => vocab.nodes[*n].name.clone(),
                        _ => cand.raw.clone(),
                    };
                    reasons.push(Reason {
                        level: vocab.levels[deeper].type_id.clone(),
                        value,
                        source: cand.source.clone(),
                        confidence: cand.conf,
                        matched: false,
                        parent: parent_hint(&cand.source, deeper),
                    });
                }
            }
            break;
        };
        // A competing value only from weaker sources (a file name against embedded
        // metadata) counts half.
        let best_tier = options[index].tier();
        let second = scored.get(1).map_or(0.0, |&(s, i)| {
            if options[i].tier() < best_tier {
                s * 0.5
            } else {
                s
            }
        });
        let mut conf = score * (1.0 - 0.5 * second * second);

        let option = &options[index];
        conf = conf.min(option.ceiling(vocab));
        if option.quality < 1.0 {
            // Only similar, never equal, to a known name: let the user confirm it.
            conf = conf.min(FUZZY_CAP);
        }
        let node = match &option.key {
            Key::Node(n) => *n,
            Key::Template(t) => vocab.instantiate(*t, parent),
            Key::New(name) => vocab.add_node(level, parent, name, Status::Proposed),
        };
        // No alias is recorded from what matched here: a value whose key differs from
        // the node's only ever matched it fuzzily (a typo, a plural, a fuzzy merge of
        // two new values), and an alias would turn that into an exact match in the
        // next round or run, past the fuzzy cap (review C19). Inferred and implied
        // candidates carry a deeper level's text anyway (review C2).
        let type_id = vocab.levels[level].type_id.clone();
        for (value, source, confidence, matched) in &option.cands {
            reasons.push(Reason {
                level: type_id.clone(),
                value: value.clone(),
                source: source.clone(),
                confidence: *confidence,
                // Matching a node analysis itself proposed is not known vocabulary:
                // such values stay teachable (review C6).
                matched: *matched
                    && (vocab.nodes[node].status == Status::Confirmed || vocab.nodes[node].seeded),
                parent: parent_hint(source, level),
            });
        }
        confs.push(conf);
        independent.push(option.independent());
        tiers.push(option.tier());
        if vocab.levels[level].type_id != SEASON {
            known = known.min(option.known());
        }
        path.push(node);
        parent = Some(node);
    }

    let mut confidence = if confs.is_empty() || path.is_empty() {
        0.0
    } else {
        let min = confs.iter().copied().fold(1.0, f64::min);
        let mean = confs.iter().sum::<f64>() / confs.len() as f64;
        0.7 * min + 0.3 * mean
    };
    if missing.is_some() {
        confidence = confidence.min(INCOMPLETE_CAP);
    }
    let embedded = !tiers.is_empty() && tiers.iter().all(|&t| t >= EMBEDDED_TIER);
    // "Season 01" is known from any other show: it says nothing about this one.
    let known_place = path
        .iter()
        .any(|&n| vocab.is_known(n) && vocab.levels[vocab.nodes[n].level].type_id != SEASON);
    // Any file can be named after a show or movie the library has: a source that knows has to
    // say so too.
    let video = vocab
        .levels
        .iter()
        .any(|l| l.type_id == SHOW || l.type_id == MOVIE);
    let vouched = if video {
        known > 0.0 && (ev.clear || known_place)
    } else {
        known_place
    };
    if !embedded && !vouched {
        // A place made only of nodes analysis proposed is its own guess, however many
        // folders and file names agree: never bulk-acceptable (review C2). Only what
        // the files themselves say (ComicInfo, OPF) or the user said for every level
        // can carry it, or a service that knows the title of a name in the form every video
        // program uses. The name alone never does, however clearly it reads.
        confidence = confidence.min(UNKNOWN_PATH_CAP);
    }
    let mut rejected = false;
    if let Some(rejected_path) = &ev.rejected_path {
        let names: Vec<&str> = path.iter().map(|&n| vocab.nodes[n].name.as_str()).collect();
        if names.join("/") == *rejected_path {
            confidence *= REJECTED_FACTOR;
            rejected = true;
        }
    }
    if !rejected {
        // Items placed somewhere only because look-ups said so earn other items no
        // "known" bonus there (design §7.1).
        for (&node, _) in path.iter().zip(&independent).filter(|(_, &i)| i) {
            vocab.nodes[node].uses += 1;
        }
    }

    let mut fields = ev.fields.clone();
    // "Kingdoms of Ash - Core Rulebook" under Kingdoms of Ash is the "Core Rulebook".
    if let Some(Value::String(product)) = fields.get("product").cloned() {
        let segments: Vec<&str> = product.split(" - ").collect();
        let names_level = |segment: &str| {
            path.iter().any(|&n| {
                let node = &vocab.nodes[n];
                node.keys.contains(&vocab.key(node.level, segment))
            })
        };
        let skip = segments
            .iter()
            .take(segments.len().saturating_sub(1))
            .take_while(|s| names_level(s))
            .count();
        if skip > 0 {
            let product = segments[skip..].join(" - ");
            fields.insert("product".into(), Value::from(product));
        }
    }
    let title = match fields.get("product") {
        Some(Value::String(product)) => Some(product.clone()),
        _ => ev.title.clone().or_else(|| series_title(vocab, ev, &path)),
    };
    if let Some(title) = title {
        fields.insert("title".into(), Value::from(title));
    }
    Outcome {
        item_id: ev.item_id,
        path,
        confidence: (confidence * 1000.0).round() / 1000.0,
        reasons,
        fields,
        rejected,
        known: missing.is_none() && known >= KNOWN_FOR_SURE,
        missing,
    }
}

/// Whether `ancestor` is `node`'s ancestor by decision rather than by guess: every
/// node from `node` up to (not including) `ancestor` is confirmed or seeded.
fn link_vouched(vocab: &Vocab, node: usize, ancestor: usize) -> bool {
    let mut current = Some(node);
    while let Some(n) = current {
        if n == ancestor {
            return true;
        }
        let o = &vocab.nodes[n];
        if !(o.status == Status::Confirmed || o.seeded) {
            return false;
        }
        current = o.parent;
    }
    true
}

/// Look for the known children of the chosen parent in the item's texts: once the
/// system is Savage Worlds, "SWADE" in the file name names its edition. Only seeded or
/// confirmed children count, and not categories (detected by their own words).
fn spot_children(
    vocab: &Vocab,
    ev: &Evidence,
    level: usize,
    parent: usize,
    options: &mut Vec<Option_>,
) {
    if vocab.levels[level].type_id == "category" || ev.texts.is_empty() {
        return;
    }
    let texts: Vec<(Vec<String>, &str, f64)> = ev
        .texts
        .iter()
        .map(|(text, source, conf)| {
            let tokens = normalize_text(text).split(' ').map(str::to_owned).collect();
            (tokens, source.as_str(), *conf)
        })
        .collect();
    for &child in &vocab.nodes[parent].children {
        let node = &vocab.nodes[child];
        if node.level != level
            || !(node.seeded || node.status == Status::Confirmed)
            || vocab.node_rejected(child)
        {
            continue;
        }
        let mut best: Option<(f64, &str, &str)> = None;
        for key in node.keys.iter().filter(|k| k.len() >= 2) {
            let phrase: Vec<&str> = key.split(' ').collect();
            for (tokens, source, conf) in &texts {
                let found = tokens
                    .windows(phrase.len())
                    .any(|w| w.iter().map(String::as_str).eq(phrase.iter().copied()));
                if found && best.is_none_or_lower(*conf) {
                    best = Some((*conf, source, key));
                }
            }
        }
        if let Some((conf, source, key)) = best {
            let cand = Cand {
                level,
                value: CandValue::Known(Target::Node(child)),
                conf: conf * 0.95,
                source: source.to_owned(),
                raw: key.to_owned(),
            };
            add_option(
                options,
                vocab,
                level,
                Key::Node(child),
                1.0,
                &cand,
                cand.conf,
                true,
            );
        }
    }
}

trait BestExt {
    fn is_none_or_lower(&self, conf: f64) -> bool;
}

impl BestExt for Option<(f64, &str, &str)> {
    fn is_none_or_lower(&self, conf: f64) -> bool {
        self.is_none_or(|(best, ..)| best < conf)
    }
}

/// When nothing names this level, a deeper value that matches exactly one known node
/// anywhere tells us its ancestor (a flat `Saga v03.cbz` → the publisher of the known
/// series Saga).
fn infer_from_below(
    vocab: &Vocab,
    ev: &Evidence,
    level: usize,
    parent: Option<usize>,
    options: &mut Vec<Option_>,
) {
    let below = level + 1;
    let mut found: Vec<(usize, &Cand, bool)> = Vec::new();
    for cand in ev
        .cands
        .iter()
        .filter(|c| c.level == below && c.value == CandValue::Text)
    {
        let mut ancestors: Vec<(usize, bool)> = vocab
            .find_anywhere(below, &cand.raw)
            .iter()
            .filter_map(|&n| Some((vocab.ancestor_at(n, level)?, n)))
            .filter(|&(a, _)| vocab.nodes[a].parent == parent && !vocab.node_rejected(a))
            .map(|(a, n)| (a, link_vouched(vocab, n, a)))
            .collect();
        // One entry per ancestor, a vouched link first.
        ancestors.sort_unstable_by_key(|&(a, vouched)| (a, !vouched));
        ancestors.dedup_by_key(|(a, _)| *a);
        if let [(ancestor, vouched)] = ancestors.as_slice() {
            found.push((*ancestor, cand, *vouched));
        }
    }
    let distinct: std::collections::HashSet<usize> = found.iter().map(|(a, ..)| *a).collect();
    if distinct.len() != 1 {
        return;
    }
    for (ancestor, cand, vouched) in found {
        let inferred = Cand {
            source: "inferred".into(),
            ..cand.clone()
        };
        add_option(
            options,
            vocab,
            level,
            Key::Node(ancestor),
            1.0,
            &inferred,
            cand.conf * 0.9,
            vouched,
        );
    }
}

/// `Saga v01`, `Batman #12`: a comic's display title from its series and number.
fn series_title(vocab: &Vocab, ev: &Evidence, path: &[usize]) -> Option<String> {
    let series_level = vocab.level_of("series")?;
    let base = path
        .iter()
        .find(|&&n| vocab.nodes[n].level == series_level)
        .map(|&n| vocab.nodes[n].name.clone())
        .or_else(|| ev.series_raw.clone())?;
    let number = |key: &str| {
        ev.fields.get(key).map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
    };
    Some(match (number("volume"), number("issue")) {
        (Some(volume), issue) => {
            let mut title = match volume.parse::<u32>() {
                Ok(v) => format!("{base} v{v:02}"),
                Err(_) => format!("{base} v{volume}"),
            };
            // Single issues of a volume: "The Invisibles v01 #3".
            if let Some(issue) = issue {
                title.push_str(&format!(" #{issue}"));
            }
            title
        }
        (None, Some(issue)) => format!("{base} #{issue}"),
        (None, None) => match ev.fields.get("subtitle").and_then(Value::as_str) {
            Some(subtitle) => format!("{base} - {subtitle}"),
            None => base,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analyze::LevelSpec, catalog::Catalog, preset::Preset};

    fn cand(level: usize, raw: &str, source: &str, conf: f64) -> Cand {
        Cand {
            level,
            value: CandValue::Text,
            conf,
            source: source.into(),
            raw: raw.into(),
        }
    }

    fn comics_vocab(catalog: &Catalog) -> Vocab {
        let preset = Preset::get("comics").unwrap();
        Vocab::load(
            catalog.conn(),
            LevelSpec::from_schema(&preset.schema),
            &preset.seed,
        )
        .unwrap()
    }

    #[test]
    fn a_place_of_proposed_nodes_only_is_never_confident() {
        let catalog = Catalog::open_in_memory().unwrap();
        let ev = |cands: Vec<Cand>| Evidence {
            item_id: 1,
            cands,
            ..Evidence::default()
        };
        // Folders and file name agree on names nobody confirmed (review C2).
        let mut vocab = comics_vocab(&catalog);
        let guessed = resolve(
            &mut vocab,
            &ev(vec![
                cand(0, "Acme Funnies", "path", 0.95),
                cand(0, "Acme Funnies", "filename", 0.9),
                cand(1, "Foo Bar", "path", 0.95),
                cand(1, "Foo Bar", "filename", 0.9),
            ]),
        );
        assert_eq!(guessed.path.len(), 2);
        assert!(
            guessed.confidence < crate::analyze::HIGH_CONFIDENCE,
            "{}",
            guessed.confidence
        );
        // What the file itself says for every level still can be.
        let mut vocab = comics_vocab(&catalog);
        let embedded = resolve(
            &mut vocab,
            &ev(vec![
                cand(0, "Acme Funnies", "comicinfo", 0.95),
                cand(1, "Foo Bar", "comicinfo", 0.95),
            ]),
        );
        assert!(embedded.confidence >= crate::analyze::HIGH_CONFIDENCE);
    }
}
