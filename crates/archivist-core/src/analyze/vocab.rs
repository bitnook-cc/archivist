//! The working ontology used while resolving: existing nodes (with aliases) plus the
//! preset's seed vocabulary, which is only written to the catalog when an item is
//! actually suggested under it. Offers spotting of known names inside text and
//! matching of extracted values against a parent's children.

use super::LevelSpec;
use crate::{
    ontology::normalize::{edition_key, normalize_name, normalize_text, similarity},
    preset::SeedNode,
    Result,
};
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Longest alias (in tokens) considered when spotting.
const MAX_SPOT_TOKENS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Confirmed,
    Proposed,
    /// From the preset; not in the catalog yet.
    Seed,
}

#[derive(Debug, Clone)]
pub(crate) struct ONode {
    /// Catalog id once it exists there.
    pub db: Option<i64>,
    pub level: usize,
    pub parent: Option<usize>,
    pub name: String,
    pub status: Status,
    /// Matching keys (see [`Vocab::key`]).
    pub keys: HashSet<String>,
    /// Display aliases to store when the node is written to the catalog.
    pub new_aliases: Vec<String>,
    pub children: Vec<usize>,
    /// Came from (or was matched to) the preset seed.
    pub seeded: bool,
    /// Number of items suggested here during this run on evidence other than tag
    /// providers (only those vouch for the node to other items).
    pub uses: usize,
}

/// A seed entry that may be instantiated under any parent (e.g. a TTRPG category).
#[derive(Debug, Clone)]
pub(crate) struct Template {
    pub level: usize,
    pub name: String,
    pub aliases: Vec<String>,
    pub keys: HashSet<String>,
}

/// What a spotted name refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Target {
    Node(usize),
}

/// A known name found inside a text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Spot {
    pub level: usize,
    pub target: Target,
    /// Word range in the text (split on whitespace), end exclusive.
    pub word_start: usize,
    pub word_end: usize,
}

/// Result of matching a value against a parent's children.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Match {
    /// An existing (or seeded) node, with match quality in 0..=1.
    Node(usize, f64),
    /// A template to instantiate under the parent.
    Template(usize, f64),
    /// The user rejected this name for this level under this parent, and no existing
    /// node there has it (analysis must not create it).
    Rejected,
    None,
}

pub(crate) struct Vocab {
    pub levels: Vec<LevelSpec>,
    pub nodes: Vec<ONode>,
    children_by_key: HashMap<(usize, Option<usize>), HashMap<String, usize>>,
    by_level: Vec<HashMap<String, Vec<usize>>>,
    pub templates: Vec<Template>,
    template_keys: Vec<HashMap<String, usize>>,
    /// Rejected names: (level, scope, key).
    rejected: HashSet<(usize, RejectScope, String)>,
    /// (level, key) of seeded deeper-level aliases unique enough to imply their parents.
    distinct: HashSet<(usize, String)>,
}

/// Where a rejected name applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RejectScope {
    Top,
    Under(usize),
}

/// Whether an edition-like alias is specific enough to be spotted on its own:
/// `pf2e`, `v5`, `cyberpunk red`, but not `5e`, `2020` or `red`.
fn is_distinct_key(key: &str) -> bool {
    if key.contains(' ') {
        return true;
    }
    let has_digit = key.chars().any(|c| c.is_ascii_digit());
    let has_alpha = key.chars().any(char::is_alphabetic);
    let plain_edition = key
        .trim_end_matches(['e', 'd'])
        .chars()
        .all(|c| c.is_ascii_digit() || c == '.');
    has_digit && has_alpha && !plain_edition && key.len() >= 2
}

impl Vocab {
    /// Load the catalog's nodes for `levels`, then overlay the preset seed.
    pub fn load(
        conn: &Connection,
        levels: Vec<LevelSpec>,
        seed: &BTreeMap<String, Vec<SeedNode>>,
    ) -> Result<Vocab> {
        let mut vocab = Vocab {
            by_level: vec![HashMap::new(); levels.len()],
            template_keys: vec![HashMap::new(); levels.len()],
            rejected: HashSet::new(),
            levels,
            nodes: Vec::new(),
            children_by_key: HashMap::new(),
            templates: Vec::new(),
            distinct: HashSet::new(),
        };

        // Values are flat (design §4.3): the tree to match against is made of the places
        // items have or are suggested, a value under the values above it on the same
        // items. A value used under several parents is one node per parent; values no
        // place uses stand on their own at their level.
        let rows: Vec<(i64, String, String, String)> = conn
            .prepare("SELECT id, type_id, name, status FROM nodes ORDER BY id")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut alias_stmt = conn.prepare("SELECT node_id, alias FROM node_aliases")?;
        let mut aliases: HashMap<i64, Vec<String>> = HashMap::new();
        for row in
            alias_stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        {
            let (id, alias) = row?;
            aliases.entry(id).or_default().push(alias);
        }
        let mut info: HashMap<i64, (usize, String, Status)> = HashMap::new();
        for (id, type_id, name, status) in &rows {
            if let Some(level) = vocab.level_of(type_id) {
                let status = if status == crate::ontology::CONFIRMED {
                    Status::Confirmed
                } else {
                    Status::Proposed
                };
                info.insert(*id, (level, name.clone(), status));
            }
        }
        let mut places: Vec<Vec<i64>> = Vec::new();
        for sql in [
            "SELECT item_id, node_id FROM item_tags WHERE state = 'applied' ORDER BY item_id, rowid",
            "SELECT item_id, node_id FROM suggestion_nodes ORDER BY item_id",
        ] {
            let pairs: Vec<(i64, i64)> = conn
                .prepare(sql)?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let mut i = 0;
            while i < pairs.len() {
                let item = pairs[i].0;
                let mut by_level: Vec<Option<i64>> = vec![None; vocab.levels.len()];
                while i < pairs.len() && pairs[i].0 == item {
                    if let Some((level, ..)) = info.get(&pairs[i].1) {
                        by_level[*level].get_or_insert(pairs[i].1);
                    }
                    i += 1;
                }
                let place: Vec<i64> = by_level.into_iter().flatten().collect();
                if !place.is_empty() {
                    places.push(place);
                }
            }
        }
        struct Built<'a> {
            info: &'a HashMap<i64, (usize, String, Status)>,
            aliases: &'a HashMap<i64, Vec<String>>,
            index_of: HashMap<(Option<usize>, i64), usize>,
            indices_of: HashMap<i64, Vec<usize>>,
        }
        impl Built<'_> {
            fn node(&mut self, vocab: &mut Vocab, parent: Option<usize>, id: i64) -> usize {
                if let Some(&index) = self.index_of.get(&(parent, id)) {
                    return index;
                }
                let (level, name, status) = &self.info[&id];
                let index = vocab.add_node(*level, parent, name, *status);
                vocab.nodes[index].db = Some(id);
                for alias in self.aliases.get(&id).into_iter().flatten() {
                    vocab.add_key(index, alias);
                }
                self.index_of.insert((parent, id), index);
                self.indices_of.entry(id).or_default().push(index);
                index
            }
        }
        let mut built = Built {
            info: &info,
            aliases: &aliases,
            index_of: HashMap::new(),
            indices_of: HashMap::new(),
        };
        for place in &places {
            let mut parent = None;
            for &id in place {
                parent = Some(built.node(&mut vocab, parent, id));
            }
        }
        for (id, ..) in &rows {
            if info.contains_key(id) && !built.indices_of.contains_key(id) {
                built.node(&mut vocab, None, *id);
            }
        }
        let indices_of = built.indices_of;

        let mut stmt = conn.prepare("SELECT type_id, parent_id, alias FROM node_rejections")?;
        for row in stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (type_id, parent, alias) = row?;
            let Some(level) = vocab.level_of(&type_id) else {
                continue;
            };
            let scopes: Vec<RejectScope> = match parent {
                0 => vec![RejectScope::Top],
                // Under every node of the parent value (gone: nothing).
                id => indices_of
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .map(|&index| RejectScope::Under(index))
                    .collect(),
            };
            let key = vocab.key(level, &alias);
            for scope in scopes {
                vocab.rejected.insert((level, scope, key.clone()));
            }
        }

        // Seed: top-level entries of the first level form the tree; top-level entries
        // of deeper levels are templates usable under any parent.
        for (type_id, entries) in seed {
            let Some(level) = vocab.level_of(type_id) else {
                continue;
            };
            for entry in entries {
                if level == 0 {
                    vocab.add_seed(entry, level, None);
                } else {
                    vocab.add_template(entry, level);
                }
            }
        }

        // Distinct seeded aliases at deeper levels imply their ancestors.
        let mut counts: HashMap<(usize, String), usize> = HashMap::new();
        for node in vocab.nodes.iter().filter(|n| n.seeded && n.level > 0) {
            for key in &node.keys {
                *counts.entry((node.level, key.clone())).or_default() += 1;
            }
        }
        vocab.distinct = counts
            .into_iter()
            .filter(|((_, key), n)| *n == 1 && is_distinct_key(key))
            .map(|(k, _)| k)
            .collect();
        Ok(vocab)
    }

    pub fn level_of(&self, type_id: &str) -> Option<usize> {
        self.levels.iter().position(|l| l.type_id == type_id)
    }

    /// The matching key of `text` at `level`: canonical edition keys for editions,
    /// normalized names otherwise.
    pub fn key(&self, level: usize, text: &str) -> String {
        if self
            .levels
            .get(level)
            .is_some_and(|l| l.type_id == "edition")
        {
            edition_key(text)
        } else {
            normalize_name(text)
        }
    }

    fn add_key(&mut self, index: usize, text: &str) {
        let level = self.nodes[index].level;
        let parent = self.nodes[index].parent;
        let mut keys = vec![self.key(level, text)];
        let plain = normalize_name(text);
        if !keys.contains(&plain) {
            keys.push(plain);
        }
        for key in keys {
            if key.is_empty() {
                continue;
            }
            // First come wins, except that a confirmed node beats an unconfirmed one.
            let confirmed = self.nodes[index].status == Status::Confirmed;
            let slot = self
                .children_by_key
                .entry((level, parent))
                .or_default()
                .entry(key.clone())
                .or_insert(index);
            if confirmed && self.nodes[*slot].status != Status::Confirmed {
                *slot = index;
            }
            let list = self.by_level[level].entry(key.clone()).or_default();
            if !list.contains(&index) {
                list.push(index);
            }
            self.nodes[index].keys.insert(key);
        }
    }

    /// Add a node in memory (not in the catalog).
    pub fn add_node(
        &mut self,
        level: usize,
        parent: Option<usize>,
        name: &str,
        status: Status,
    ) -> usize {
        let index = self.nodes.len();
        self.nodes.push(ONode {
            db: None,
            level,
            parent,
            name: name.to_owned(),
            status,
            keys: HashSet::new(),
            new_aliases: Vec::new(),
            children: Vec::new(),
            seeded: false,
            uses: 0,
        });
        if let Some(p) = parent {
            self.nodes[p].children.push(index);
        }
        self.add_key(index, name);
        index
    }

    /// Record an alias on a node (matching key now, stored when the node is written).
    pub fn add_alias(&mut self, index: usize, alias: &str) {
        self.add_key(index, alias);
        if !self.nodes[index].new_aliases.iter().any(|a| a == alias) {
            self.nodes[index].new_aliases.push(alias.to_owned());
        }
    }

    fn add_seed(&mut self, entry: &SeedNode, level: usize, parent: Option<usize>) {
        // Overlay onto an existing node with the same name or alias.
        let mut names = vec![entry.name.as_str()];
        names.extend(entry.aliases.iter().map(String::as_str));
        let existing = names.iter().find_map(|n| {
            let key = self.key(level, n);
            self.children_by_key
                .get(&(level, parent))
                .and_then(|m| m.get(&key))
                .copied()
        });
        let index = match existing {
            Some(index) => index,
            None => self.add_node(level, parent, &entry.name, Status::Seed),
        };
        self.nodes[index].seeded = true;
        for alias in &entry.aliases {
            self.add_alias(index, alias);
        }
        if existing.is_some() {
            // Aliases of existing nodes are only used for matching in this run.
            self.nodes[index].new_aliases.clear();
        }
        let next = level + 1;
        if let Some(children) = self
            .levels
            .get(next)
            .and_then(|spec| entry.children.get(&spec.type_id))
        {
            for child in children {
                self.add_seed(child, next, Some(index));
            }
        }
    }

    fn add_template(&mut self, entry: &SeedNode, level: usize) {
        let index = self.templates.len();
        let mut keys = HashSet::new();
        for text in std::iter::once(&entry.name).chain(&entry.aliases) {
            let key = self.key(level, text);
            if !key.is_empty() {
                self.template_keys[level]
                    .entry(key.clone())
                    .or_insert(index);
                keys.insert(key);
            }
        }
        self.templates.push(Template {
            level,
            name: entry.name.clone(),
            aliases: entry.aliases.clone(),
            keys,
        });
    }

    /// Instantiate a template under `parent` (or return the existing instance).
    pub fn instantiate(&mut self, template: usize, parent: Option<usize>) -> usize {
        let t = self.templates[template].clone();
        let existing = t.keys.iter().find_map(|key| {
            self.children_by_key
                .get(&(t.level, parent))
                .and_then(|m| m.get(key))
                .copied()
        });
        let index =
            existing.unwrap_or_else(|| self.add_node(t.level, parent, &t.name, Status::Seed));
        self.nodes[index].seeded = true;
        for alias in &t.aliases {
            self.add_key(index, alias);
            if existing.is_none() {
                self.nodes[index].new_aliases.push(alias.clone());
            }
        }
        index
    }

    /// Whether the level has any vocabulary under `parent` (children or templates).
    pub fn has_vocabulary(&self, level: usize, parent: Option<usize>) -> bool {
        self.children_by_key
            .get(&(level, parent))
            .is_some_and(|m| !m.is_empty())
            || !self.template_keys[level].is_empty()
    }

    /// Ancestor of `node` at `level` (or the node itself).
    pub fn ancestor_at(&self, node: usize, level: usize) -> Option<usize> {
        let mut current = Some(node);
        while let Some(n) = current {
            if self.nodes[n].level == level {
                return Some(n);
            }
            if self.nodes[n].level < level {
                return None;
            }
            current = self.nodes[n].parent;
        }
        None
    }

    /// Whether the user rejected `key` at `level` under `parent`, or everywhere (a
    /// rejected value, `Catalog::node_reject`).
    pub fn is_rejected(&self, level: usize, parent: Option<usize>, key: &str) -> bool {
        let key = key.to_owned();
        self.rejected
            .contains(&(level, RejectScope::Top, key.clone()))
            || parent.is_some_and(|p| self.rejected.contains(&(level, RejectScope::Under(p), key)))
    }

    /// Whether node `n` is known vocabulary: confirmed by the user or from the seed.
    /// Nodes analysis proposed are guesses, not names to look for.
    pub fn is_known(&self, n: usize) -> bool {
        self.nodes[n].status == Status::Confirmed || self.nodes[n].seeded
    }

    /// Whether choosing node `n` would create a name the user rejected: it is not in
    /// the catalog yet and one of its names is rejected under its parent. Checked
    /// against the node, not the text that led to it, so another spelling of a
    /// rejected seed name or a deeper name implying it does not bring it back
    /// (review C31).
    pub fn node_rejected(&self, n: usize) -> bool {
        let node = &self.nodes[n];
        node.db.is_none()
            && node
                .keys
                .iter()
                .chain(std::iter::once(&self.key(node.level, &node.name)))
                .any(|k| self.is_rejected(node.level, node.parent, k))
    }

    /// Match `text` against the children of `parent` at `level`: exact key, then
    /// templates, then fuzzy (not for editions). Existing nodes always match; a name the
    /// user rejected under this parent only stops a new node (template instance or
    /// new value) from being created: [`Match::Rejected`].
    pub fn match_text(&self, level: usize, parent: Option<usize>, text: &str) -> Match {
        let key = self.key(level, text);
        if key.is_empty() {
            return Match::None;
        }
        let result = self.match_key(level, parent, &key);
        let rejected = match result {
            // A seed entry not in the catalog yet would be created, too.
            Match::Node(n, _) => {
                self.nodes[n].db.is_none()
                    && (self.is_rejected(level, parent, &key) || self.node_rejected(n))
            }
            Match::Template(t, _) => {
                self.is_rejected(level, parent, &key)
                    || self.templates[t]
                        .keys
                        .iter()
                        .any(|k| self.is_rejected(level, parent, k))
            }
            Match::None => self.is_rejected(level, parent, &key),
            Match::Rejected => false,
        };
        if rejected {
            Match::Rejected
        } else {
            result
        }
    }

    fn match_key(&self, level: usize, parent: Option<usize>, key: &str) -> Match {
        let key = key.to_owned();
        let children = self.children_by_key.get(&(level, parent));
        if let Some(&index) = children.and_then(|m| m.get(&key)) {
            return Match::Node(index, 1.0);
        }
        if let Some(&t) = self.template_keys[level].get(&key) {
            return Match::Template(t, 1.0);
        }
        let spec = &self.levels[level];
        let Some(threshold) = spec.fuzzy_threshold() else {
            return Match::None;
        };
        let mut best = Match::None;
        let mut best_score = threshold;
        if let Some(children) = children {
            for (k, &index) in children {
                let score = similarity(&key, k);
                if score >= best_score {
                    best_score = score;
                    best = Match::Node(index, score);
                }
            }
        }
        for (k, &t) in &self.template_keys[level] {
            let score = similarity(&key, k);
            if score > best_score {
                best_score = score;
                best = Match::Template(t, score);
            }
        }
        best
    }

    /// Nodes at `level` anywhere in the tree whose key equals that of `text`.
    pub fn find_anywhere(&self, level: usize, text: &str) -> &[usize] {
        let key = self.key(level, text);
        self.by_level[level].get(&key).map_or(&[], Vec::as_slice)
    }

    /// Spot known names in `text`: aliases of top-level nodes, and distinct seeded
    /// aliases of deeper levels (which imply their parents). Longest match wins.
    /// Single-word aliases only count at the start of a ` - ` segment, on acronym-like
    /// words (`CoC`, `PF2e`) or when at least 7 letters long, so ordinary title words
    /// are not mistaken for names.
    pub fn spot(&self, text: &str) -> Vec<Spot> {
        struct Token {
            text: String,
            word: usize,
            strong: bool,
        }
        let mut tokens: Vec<Token> = Vec::new();
        let mut segment_start = true;
        for (word_index, word) in text.split_whitespace().enumerate() {
            if word.chars().all(|c| matches!(c, '-' | '–' | '—')) {
                segment_start = true;
                continue;
            }
            let upper = word.chars().filter(|c| c.is_uppercase()).count();
            let digit = word.chars().any(|c| c.is_ascii_digit());
            let acronym = word.chars().count() <= 7
                && upper >= 1
                && (upper >= 2 || digit)
                && word.chars().next().is_some_and(char::is_uppercase);
            for (i, token) in normalize_text(word)
                .split(' ')
                .filter(|t| !t.is_empty())
                .enumerate()
            {
                tokens.push(Token {
                    text: token.to_owned(),
                    word: word_index,
                    strong: acronym || (segment_start && i == 0),
                });
            }
            segment_start = false;
        }
        let mut spots = Vec::new();
        let mut i = 0;
        while i < tokens.len() {
            let mut found: Option<(usize, Spot)> = None;
            let longest = MAX_SPOT_TOKENS.min(tokens.len() - i);
            for n in (1..=longest).rev() {
                let phrase = tokens[i..i + n]
                    .iter()
                    .map(|t| t.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                if n == 1 && !tokens[i].strong && phrase.chars().count() < 7 {
                    continue;
                }
                let target = self.spot_phrase(&phrase);
                if let Some((level, target)) = target {
                    found = Some((
                        n,
                        Spot {
                            level,
                            target,
                            word_start: tokens[i].word,
                            word_end: tokens[i + n - 1].word + 1,
                        },
                    ));
                    break;
                }
            }
            match found {
                Some((n, spot)) => {
                    spots.push(spot);
                    i += n;
                }
                None => i += 1,
            }
        }
        spots
    }

    fn spot_phrase(&self, phrase: &str) -> Option<(usize, Target)> {
        // Deeper distinct aliases first: "pathfinder 2e" should beat "pathfinder".
        for level in (1..self.levels.len()).rev() {
            let key = self.key(level, phrase);
            if self.distinct.contains(&(level, key.clone())) {
                if let Some(&index) = self.by_level[level].get(&key).and_then(|v| v.first()) {
                    if !self.node_rejected(index) {
                        return Some((level, Target::Node(index)));
                    }
                }
            }
        }
        let key = self.key(0, phrase);
        let candidates = self.by_level.first()?.get(&key)?;
        // Prefer confirmed, then seeded, then most recently created nodes.
        candidates
            .iter()
            .copied()
            // A node analysis only proposed (in this run or an earlier one) is no
            // known name: spotting it would make the next round find its own guess
            // again, at a higher confidence (review C2).
            .filter(|&i| self.is_known(i) && !self.node_rejected(i))
            .max_by_key(|&i| {
                (
                    self.nodes[i].status == Status::Confirmed,
                    self.nodes[i].seeded,
                )
            })
            .map(|i| (0, Target::Node(i)))
    }

    /// Nodes created or used in this run that are not yet in the catalog, parents first.
    pub fn unsaved_in_order(&self, index: usize) -> Vec<usize> {
        let mut chain = Vec::new();
        let mut current = Some(index);
        while let Some(n) = current {
            if self.nodes[n].db.is_none() {
                chain.push(n);
            }
            current = self.nodes[n].parent;
        }
        chain.reverse();
        chain
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::Catalog, preset::Preset};

    fn ttrpg_vocab() -> Vocab {
        let catalog = Catalog::open_in_memory().unwrap();
        let preset = Preset::get("ttrpg").unwrap();
        let levels = LevelSpec::from_schema(&preset.schema);
        Vocab::load(catalog.conn(), levels, &preset.seed).unwrap()
    }

    fn spotted_names(vocab: &Vocab, text: &str) -> Vec<String> {
        vocab
            .spot(text)
            .iter()
            .map(|s| match s.target {
                Target::Node(i) => vocab.nodes[i].name.clone(),
            })
            .collect()
    }

    #[test]
    fn spots_systems_and_distinct_editions() {
        let v = ttrpg_vocab();
        assert_eq!(spotted_names(&v, "D&D 5E - Player's Handbook"), ["5e"]);
        assert_eq!(
            spotted_names(&v, "Dungeons and Dragons 5e Monster Manual"),
            ["D&D"]
        );
        assert_eq!(spotted_names(&v, "PF2e Core Rulebook"), ["2e"]);
        assert_eq!(
            spotted_names(&v, "CoC 7th Ed - Keeper Rulebook"),
            ["Call of Cthulhu"]
        );
        assert_eq!(
            spotted_names(&v, "Blades in the Dark - Quickstart"),
            ["Blades in the Dark"]
        );
        assert_eq!(spotted_names(&v, "Cyberpunk RED Core Rulebook"), ["RED"]);
        assert!(spotted_names(&v, "The Red Hand of Doom").is_empty());
        assert!(spotted_names(&v, "Twist of fate").is_empty());
    }

    #[test]
    fn proposed_nodes_are_not_spotted() {
        let catalog = Catalog::open_in_memory().unwrap();
        catalog
            .conn()
            .execute_batch(
                "INSERT INTO node_types(id, label, hierarchical) VALUES ('system', 'System', 1);
                 INSERT INTO nodes(type_id, name, sort_name, status)
                   VALUES ('system', 'Kingdoms of Ash', 'kingdoms of ash', 'proposed');",
            )
            .unwrap();
        let text = "Kingdoms of Ash - Core Rulebook";
        // Review C2: analysis's own guess is no known name for the next round.
        assert!(spotted_names(&ttrpg_vocab_of(&catalog), text).is_empty());
        catalog
            .conn()
            .execute("UPDATE nodes SET status = 'confirmed'", [])
            .unwrap();
        assert_eq!(
            spotted_names(&ttrpg_vocab_of(&catalog), text),
            ["Kingdoms of Ash"]
        );
    }

    fn ttrpg_vocab_of(catalog: &Catalog) -> Vocab {
        let preset = Preset::get("ttrpg").unwrap();
        Vocab::load(
            catalog.conn(),
            LevelSpec::from_schema(&preset.schema),
            &preset.seed,
        )
        .unwrap()
    }

    #[test]
    fn a_rejected_seed_name_is_rejected_in_every_spelling() {
        let catalog = Catalog::open_in_memory().unwrap();
        catalog
            .conn()
            .execute(
                "INSERT INTO node_rejections(type_id, parent_id, alias) VALUES ('system', 0, ?1)",
                [normalize_name("D&D")],
            )
            .unwrap();
        let preset = Preset::get("ttrpg").unwrap();
        let v = Vocab::load(
            catalog.conn(),
            LevelSpec::from_schema(&preset.schema),
            &preset.seed,
        )
        .unwrap();
        // Review C31: the text's key is not rejected, the node it leads to is.
        assert_eq!(v.match_text(0, None, "Dungeons & Dragons"), Match::Rejected);
        assert!(spotted_names(&v, "Dungeons and Dragons 5e Monster Manual").is_empty());
        let dnd = v.find_anywhere(0, "D&D")[0];
        assert!(v.node_rejected(dnd));
    }

    #[test]
    fn matches_editions_by_key_and_categories_by_template() {
        let mut v = ttrpg_vocab();
        let dnd = v.find_anywhere(0, "Dungeons & Dragons")[0];
        assert!(matches!(
            v.match_text(1, Some(dnd), "5th Edition"),
            Match::Node(..)
        ));
        assert!(matches!(v.match_text(1, Some(dnd), "7e"), Match::None));
        let Match::Template(t, _) = v.match_text(2, Some(dnd), "Modules") else {
            panic!("category template");
        };
        let a = v.instantiate(t, Some(dnd));
        assert_eq!(v.nodes[a].name, "Adventures");
        assert_eq!(v.instantiate(t, Some(dnd)), a);
        assert!(matches!(v.match_text(2, Some(dnd), "Adventure"), Match::Node(i, _) if i == a));
    }
}
