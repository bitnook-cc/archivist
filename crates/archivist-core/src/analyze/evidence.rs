//! Turning an item's signals into candidates per hierarchy level.
//!
//! A candidate is either a raw text value (matched against the ontology later) or a
//! known node spotted in some text. Confidence reflects the source: embedded metadata
//! > curated folders > file names > PDF titles (design §6.1).

use super::vocab::{Target, Vocab};
use crate::{
    extract::{
        filename::detect_category, parse_filename, Signal, SOURCE_FILENAME, SOURCE_PATH,
        SOURCE_USER,
    },
    ontology::normalize::{normalize_name, similarity},
};
use regex::Regex;
use serde_json::{Map, Value};
use std::{collections::BTreeMap, sync::OnceLock};

/// Folder names that say nothing about the hierarchy.
const JUNK_FOLDERS: &[&str] = &[
    "downloads",
    "download",
    "new folder",
    "misc",
    "miscellaneous",
    "unsorted",
    "inbox",
    "_inbox",
    "to sort",
    "sort",
    "incoming",
    "temp",
    "tmp",
    "torrents",
    "comics",
    "comic",
    "books",
    "ebooks",
    "ebook",
    "pdf",
    "pdfs",
    "rpg",
    "rpgs",
    "ttrpg",
    "ttrpgs",
    "library",
    "archive",
    "archives",
    "files",
    "stuff",
    "other",
    "others",
    "various",
    "collection",
    "desktop",
    "documents",
    "my documents",
    "cbz",
    "cbr",
    "scans",
    "new",
    "old",
    "done",
    "read",
    "unread",
    "to read",
    "todo",
    "dropbox",
    "onedrive",
    "icloud",
    "bundle",
    "bundles",
    "humble bundle",
    "bundle of holding",
    "drivethrurpg",
    "dtrpg",
    "backup",
];

/// Where a candidate value came from (shown to the user as the reason).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CandValue {
    /// A raw value to match or create.
    Text,
    /// A known node or template spotted in some text.
    Known(Target),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Cand {
    pub level: usize,
    pub value: CandValue,
    pub conf: f64,
    pub source: String,
    /// The text as found.
    pub raw: String,
}

/// Everything known about one item before resolution.
#[derive(Debug, Clone, Default)]
pub(crate) struct Evidence {
    pub item_id: i64,
    pub cands: Vec<Cand>,
    /// Non-hierarchy fields (volume, issue, year, isbn, product, …).
    pub fields: Map<String, Value>,
    /// Display title (for series-based libraries, completed after resolution).
    pub title: Option<String>,
    /// Raw series text from metadata or the file name.
    pub series_raw: Option<String>,
    /// A path (`A/B/C`) the user rejected for this item.
    pub rejected_path: Option<String>,
    /// Texts that were searched for known names: (text, source, confidence). Used to
    /// spot children of the chosen parent (a system's edition aliases) later.
    pub texts: Vec<(String, String, f64)>,
    /// Sum of the best candidate confidence per level (processing order).
    pub strength: f64,
    /// What a tag provider named above a level it tagged: (source, level type) →
    /// parent value ("provider:comicvine", "series") → "Image". From the provider's
    /// value for the level above, or, at the top level, its `publisher` when that is
    /// no level of the library (a series-only comics library).
    pub parents: BTreeMap<(String, String), String>,
    /// The name spells the whole place out in a fixed form (`Inception (2010)`, `The
    /// Wire S01E02`): sure without a known value in it once a service knows the title
    /// too ([`super::video`]).
    pub clear: bool,
}

/// What the evidence builder needs to know about an item.
pub(crate) struct ItemInput<'a> {
    pub item_id: i64,
    pub path: &'a str,
    pub signals: &'a [Signal],
    /// The item's product folder (TTRPG), whose name is the product.
    pub product_dir: Option<&'a str>,
    /// Items are multi-file products named by the item level (TTRPG).
    pub products: bool,
}

/// Library-wide mapping of folder depth → level, with strength in 0..=1.
pub(crate) type DepthMap = Vec<Option<(usize, f64)>>;

pub(crate) fn is_junk_folder(name: &str) -> bool {
    let norm = normalize_name(name);
    norm.is_empty() || JUNK_FOLDERS.contains(&norm.as_str())
}

fn edition_word() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(\d{1,2}(\.\d)?(e|st|nd|rd|th)|ed\.?|edition|[a-z]{2,5}\d{1,2}e|rpg|-)$")
            .expect("valid regex")
    })
}

/// Folder components of `path` above the file, stopping at the product folder.
pub(crate) fn folders<'a>(path: &'a str, product_dir: Option<&str>) -> Vec<&'a str> {
    let dir = match path.rfind('/') {
        Some(i) => &path[..i],
        None => return Vec::new(),
    };
    let dir = match product_dir {
        Some(product) if dir == product || dir.starts_with(&format!("{product}/")) => {
            match product.rfind('/') {
                Some(i) => &dir[..i],
                None => "",
            }
        }
        _ => dir,
    };
    dir.split('/').filter(|c| !c.is_empty()).collect()
}

/// The outermost level a folder name is evidence for, if any (for depth statistics).
pub(crate) fn folder_level(vocab: &Vocab, name: &str) -> Option<usize> {
    if is_junk_folder(name) {
        return None;
    }
    let spotted = vocab.spot(name).iter().map(|s| s.level).min();
    let named = (0..vocab.levels.len()).find(|&l| !vocab.find_anywhere(l, name).is_empty());
    let category = vocab
        .level_of("category")
        .filter(|_| detect_category(name).is_some());
    [spotted, named, category].into_iter().flatten().min()
}

struct Builder<'v> {
    vocab: &'v Vocab,
    cands: Vec<Cand>,
    texts: Vec<(String, String, f64)>,
}

impl Builder<'_> {
    fn push(&mut self, level: usize, value: CandValue, conf: f64, source: &str, raw: &str) {
        let raw = raw.trim();
        if raw.is_empty() || conf <= 0.0 {
            return;
        }
        // A value with no letters or digits (`?`, `!!!`) names nothing: it would match
        // no node and could never be found again (review C17).
        if value == CandValue::Text && self.vocab.key(level, raw).is_empty() {
            return;
        }
        self.cands.push(Cand {
            level,
            value,
            conf,
            source: source.to_owned(),
            raw: raw.to_owned(),
        });
    }

    fn text(&mut self, type_id: &str, conf: f64, source: &str, raw: &str) {
        if let Some(level) = self.vocab.level_of(type_id) {
            self.push(level, CandValue::Text, conf, source, raw);
        }
    }

    /// Spot known names in `text`. Returns the deepest level spotted.
    fn spot(&mut self, text: &str, conf_top: f64, conf_deep: f64, source: &str) -> Option<usize> {
        self.texts
            .push((text.to_owned(), source.to_owned(), conf_deep));
        let words: Vec<&str> = text.split_whitespace().collect();
        let mut deepest = None;
        for spot in self.vocab.spot(text) {
            let raw = words[spot.word_start..spot.word_end.min(words.len())].join(" ");
            let conf = if spot.level == 0 { conf_top } else { conf_deep };
            self.push(
                spot.level,
                CandValue::Known(spot.target),
                conf,
                source,
                &raw,
            );
            deepest = deepest.max(Some(spot.level));
        }
        deepest
    }

    /// Edition marker and category word in a short text (folder name, PDF title).
    fn markers(&mut self, text: &str, conf: f64, source: &str) -> Option<usize> {
        let mut deepest = None;
        let parsed = parse_filename(text);
        if let (Some(edition), Some(level)) = (parsed.edition, self.vocab.level_of("edition")) {
            self.push(level, CandValue::Text, conf, source, &edition);
            deepest = deepest.max(Some(level));
        }
        let category = detect_category(text).or_else(|| {
            // A folder named exactly like a known category ("Supplements").
            let level = self.vocab.level_of("category")?;
            match self.vocab.match_text(level, None, text) {
                super::vocab::Match::Template(t, q) if q >= 1.0 => {
                    Some(self.vocab.templates[t].name.clone())
                }
                _ => None,
            }
        });
        if let (Some(category), Some(level)) = (category, self.vocab.level_of("category")) {
            self.push(level, CandValue::Text, conf * 0.95, source, &category);
            deepest = deepest.max(Some(level));
        }
        deepest
    }
}

fn first<'a>(signals: &'a [Signal], source: &str, key: &str) -> Option<&'a Signal> {
    signals.iter().find(|s| s.source == source && s.key == key)
}

/// Best signal for a key across sources (highest confidence).
fn best<'a>(signals: &'a [Signal], key: &str) -> Option<&'a Signal> {
    signals
        .iter()
        .filter(|s| s.key == key && !s.value.trim().is_empty())
        .max_by(|a, b| a.confidence.total_cmp(&b.confidence))
}

/// Build the evidence for one item.
pub(crate) fn build(vocab: &Vocab, depth: &DepthMap, input: &ItemInput<'_>) -> Evidence {
    let mut b = Builder {
        vocab,
        cands: Vec::new(),
        texts: Vec::new(),
    };
    let signals = input.signals;
    let comics = vocab
        .levels
        .first()
        .is_some_and(|l| l.type_id == "publisher");
    let books = vocab.level_of("author").is_some();

    // 1. Signals whose key names a level (embedded metadata, user, file name).
    for s in signals {
        let Some(level) = vocab.level_of(&s.key) else {
            continue;
        };
        let usable = match s.source.as_str() {
            SOURCE_FILENAME => match s.key.as_str() {
                "series" => !books,
                _ => true,
            },
            SOURCE_PATH => false,
            _ => true,
        };
        if usable {
            b.push(level, CandValue::Text, s.confidence, &s.source, &s.value);
        }
    }

    // 2. The file name: known names, edition prefix, tags.
    let cleaned = first(signals, SOURCE_FILENAME, "cleaned").map(|s| s.value.clone());
    if let Some(cleaned) = &cleaned {
        let top = if comics { 0.45 } else { 0.85 };
        b.spot(cleaned, top, 0.9, SOURCE_FILENAME);
    }
    if let Some(prefix) = first(signals, SOURCE_FILENAME, "edition_prefix") {
        b.spot(&prefix.value.to_uppercase(), 0.85, 0.85, SOURCE_FILENAME);
    }
    for tag in signals
        .iter()
        .filter(|s| s.source == SOURCE_FILENAME && s.key == "tag")
    {
        b.spot(&tag.value, 0.7, 0.7, "filename tag");
    }
    let segments: Vec<&str> = cleaned.as_deref().unwrap_or("").split(" - ").collect();
    if books && segments.len() >= 2 {
        b.text("author", 0.6, SOURCE_FILENAME, segments[0]);
    }
    // 3. PDF / OPF titles and subjects.
    for (key, conf) in [("title", 0.6), ("subject", 0.5), ("keywords", 0.5)] {
        for s in signals
            .iter()
            .filter(|s| s.key == key && (s.source == "pdfinfo" || s.source == "opf"))
        {
            b.spot(&s.value, conf, conf, &s.source);
            if !comics {
                b.markers(&s.value, conf, &s.source);
            }
        }
    }

    // 4. Folders.
    let series_raw = best(signals, "series").map(|s| s.value.clone());
    let series_level = vocab.level_of("series");
    let mut last_level: Option<usize> = None;
    for (k, name) in folders(input.path, input.product_dir)
        .into_iter()
        .enumerate()
    {
        if is_junk_folder(name) {
            continue;
        }
        let source = SOURCE_PATH;
        let mut hit = b.spot(name, 0.9, 0.9, source);
        if !comics {
            hit = hit.max(b.markers(name, 0.9, source));
        }
        if hit.is_none() {
            // Exact name of a known node at some level (not one analysis proposed,
            // review C2: that is the folder's own guess from the previous round).
            for level in 0..vocab.levels.len() {
                if let Some(&node) = vocab
                    .find_anywhere(level, name)
                    .iter()
                    .find(|&&n| vocab.is_known(n))
                {
                    b.push(
                        level,
                        CandValue::Known(Target::Node(node)),
                        0.85,
                        source,
                        name,
                    );
                    hit = Some(level);
                    break;
                }
            }
        }
        if hit.is_none() {
            let matches_series = series_raw
                .as_deref()
                .is_some_and(|s| similarity(&normalize_name(s), &normalize_name(name)) >= 0.88);
            if let (true, Some(level)) = (matches_series, series_level) {
                b.push(level, CandValue::Text, 0.85, source, name);
                hit = Some(level);
            } else if let Some(level) = last_level
                .map(|l| l + 1)
                .filter(|&l| l < vocab.levels.len())
            {
                b.push(level, CandValue::Text, 0.75, source, name);
                hit = Some(level);
            } else if let Some(Some((level, strength))) = depth.get(k) {
                b.push(
                    *level,
                    CandValue::Text,
                    0.45 + 0.35 * strength,
                    source,
                    name,
                );
                hit = Some(*level);
            }
        }
        if hit.is_some() {
            last_level = hit;
        }
    }

    // "Unknown Game - Core Rulebook": with no other clue, the first segment of the file
    // name is probably the top level.
    let known_top = b
        .cands
        .iter()
        .any(|c| c.level == 0 || matches!(c.value, CandValue::Known(_)));
    if !comics && !books && !known_top && segments.len() >= 2 && !vocab.levels.is_empty() {
        let head = product_name(vocab, segments[0]);
        if detect_category(&head).is_none() {
            b.push(0, CandValue::Text, 0.5, SOURCE_FILENAME, &head);
        }
    }

    // 5. Fields.
    let mut fields = Map::new();
    let level_keys: Vec<&str> = vocab.levels.iter().map(|l| l.type_id.as_str()).collect();
    for key in [
        "volume",
        "issue",
        "issue_count",
        "year",
        "isbn",
        "series_index",
        "writer",
        "product_code",
        "publisher",
        "author",
        "series_year",
    ] {
        if level_keys.contains(&key) {
            continue;
        }
        if let Some(s) = best(signals, key) {
            let value = match s.value.parse::<i64>() {
                Ok(n) if matches!(key, "volume" | "issue_count" | "year" | "series_year") => {
                    Value::from(n)
                }
                _ => Value::from(s.value.trim()),
            };
            fields.insert(key.to_owned(), value);
        }
    }
    // ComicInfo's <Volume> is often the year the series started (`Batman (2016)`).
    if !fields.contains_key("series_year") {
        if let Some(year) = first(signals, "comicinfo", "volume")
            .and_then(|s| s.value.trim().parse::<i64>().ok())
            .filter(|y| (1900..=2100).contains(y))
        {
            fields.insert("series_year".into(), Value::from(year));
        }
    }
    // A comic's subtitle ("Head Games" in "Locke & Key - Vol 02 - Head Games"): the
    // ComicInfo title, the file name's title part, or what follows the volume in an
    // EPUB/PDF title ("Locke & Key, Vol. 2: Head Games").
    if comics {
        let subtitle = first(signals, "comicinfo", "title")
            .map(|s| s.value.trim().to_owned())
            .or_else(|| first(signals, SOURCE_FILENAME, "title").map(|s| s.value.clone()))
            .or_else(|| {
                ["opf", "pdfinfo"].iter().find_map(|source| {
                    let title = &first(signals, source, "title")?.value;
                    let parsed = parse_filename(&title.replace(':', " - "));
                    parsed.volume.and(parsed.title)
                })
            })
            .filter(|s| !s.is_empty());
        if let Some(subtitle) = subtitle {
            fields.insert("subtitle".into(), Value::from(subtitle));
        }
    }
    if let Some(page_count) =
        first(signals, "pdfinfo", "page_count").and_then(|s| s.value.parse::<i64>().ok())
    {
        fields.insert("pages".into(), Value::from(page_count));
    }

    // 6. Title.
    let title = if input.products {
        let product = match input.product_dir {
            Some(dir) => {
                let name = dir.rsplit('/').next().unwrap_or(dir);
                Some(parse_filename(name).cleaned)
            }
            None => cleaned.as_deref().map(|c| product_name(vocab, c)),
        };
        if let Some(product) = &product {
            fields.insert("product".into(), Value::from(product.clone()));
        }
        product
    } else if comics {
        None // completed after resolution, from the series
    } else {
        first(signals, "opf", "title")
            .or_else(|| first(signals, "comicinfo", "title"))
            .or_else(|| {
                // A tag provider's title (Open Library), best first.
                signals
                    .iter()
                    .filter(|s| {
                        s.key == "title"
                            && s.source.starts_with(super::resolve::PROVIDER_PREFIX)
                            && !s.value.trim().is_empty()
                    })
                    .max_by(|a, b| a.confidence.total_cmp(&b.confidence))
            })
            .map(|s| s.value.clone())
            .or_else(|| {
                let c = cleaned.as_deref()?;
                Some(match c.split_once(" - ") {
                    Some((_, rest)) if books => rest.to_owned(),
                    _ => c.to_owned(),
                })
            })
    };

    let mut parents = BTreeMap::new();
    for s in signals.iter().filter(|s| {
        s.source.starts_with(super::resolve::PROVIDER_PREFIX) && !s.value.trim().is_empty()
    }) {
        let Some(level) = vocab.level_of(&s.key) else {
            continue;
        };
        let above = match level.checked_sub(1) {
            Some(up) => vocab.levels[up].type_id.as_str(),
            None if s.key == "series" => "publisher",
            None => continue,
        };
        if let Some(p) = first(signals, &s.source, above).filter(|p| !p.value.trim().is_empty()) {
            parents.insert((s.source.clone(), s.key.clone()), p.value.trim().to_owned());
        }
    }
    let rejected_path = first(signals, SOURCE_USER, "rejected_path").map(|s| s.value.clone());
    let strength = (0..vocab.levels.len())
        .map(|l| {
            b.cands
                .iter()
                .filter(|c| c.level == l)
                .map(|c| c.conf)
                .fold(0.0, f64::max)
        })
        .sum();
    Evidence {
        item_id: input.item_id,
        cands: b.cands,
        fields,
        title,
        series_raw: series_raw.or(cleaned),
        rejected_path,
        texts: b.texts,
        strength,
        parents,
        clear: false,
    }
}

/// The product name in a TTRPG file name: the cleaned name without the leading or
/// trailing system/edition words (`D&D 5E - Player's Handbook` → `Player's Handbook`).
pub(crate) fn product_name(vocab: &Vocab, cleaned: &str) -> String {
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    let mut classifier = vec![false; words.len()];
    for spot in vocab.spot(cleaned) {
        for flag in classifier
            .iter_mut()
            .take(spot.word_end.min(words.len()))
            .skip(spot.word_start)
        {
            *flag = true;
        }
    }
    for (i, word) in words.iter().enumerate() {
        if edition_word().is_match(word) {
            classifier[i] = true;
        }
    }
    let start = classifier.iter().position(|c| !c).unwrap_or(words.len());
    let end = classifier.iter().rposition(|c| !c).map_or(start, |i| i + 1);
    let product = words[start..end.max(start)].join(" ");
    let product = product.trim_matches(|c: char| c == '-' || c.is_whitespace());
    if product.is_empty() {
        cleaned.to_owned()
    } else {
        product.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analyze::LevelSpec, catalog::Catalog, preset::Preset};

    #[test]
    fn product_names_drop_system_words() {
        let catalog = Catalog::open_in_memory().unwrap();
        let preset = Preset::get("ttrpg").unwrap();
        let vocab = Vocab::load(
            catalog.conn(),
            LevelSpec::from_schema(&preset.schema),
            &preset.seed,
        )
        .unwrap();
        assert_eq!(
            product_name(&vocab, "D&D 5E - Player's Handbook"),
            "Player's Handbook"
        );
        assert_eq!(product_name(&vocab, "PF2e Core Rulebook"), "Core Rulebook");
        assert_eq!(
            product_name(&vocab, "CoC 7th Ed - Keeper Rulebook"),
            "Keeper Rulebook"
        );
        assert_eq!(product_name(&vocab, "Curse of Strahd"), "Curse of Strahd");
        assert_eq!(product_name(&vocab, "Mothership"), "Mothership");
        assert_eq!(product_name(&vocab, "Monster Manual 5e"), "Monster Manual");
    }

    #[test]
    fn folders_stop_at_the_product_folder() {
        assert_eq!(
            folders(
                "D&D/5e/Adventures/CoS/Maps/a.jpg",
                Some("D&D/5e/Adventures/CoS")
            ),
            ["D&D", "5e", "Adventures"]
        );
        assert_eq!(folders("a.pdf", None), Vec::<&str>::new());
        assert_eq!(folders("A/B/c.pdf", None), ["A", "B"]);
    }
}
