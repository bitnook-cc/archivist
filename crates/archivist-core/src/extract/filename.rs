//! Filename parsing (design §6.1): strips scan-group noise and normalizes separators,
//! then picks out volume/issue numbers, years, TTRPG edition markers, category words
//! and product codes. The parser is purely syntactic; recognizing known names (game
//! systems, publishers) is done later against the ontology vocabulary.

use crate::ontology::normalize::{edition_key, normalize_text};
use regex::Regex;
use serde::Serialize;
use std::sync::OnceLock;

/// What a file name says about its content.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ParsedName {
    /// The name without extension, bracketed groups and noise, separators normalized
    /// (`_` and dots become spaces, dashes become ` - `).
    pub cleaned: String,
    /// `cleaned` split on ` - `.
    pub segments: Vec<String>,
    /// Series name (text before the volume/issue marker, or the first segment).
    pub series: Option<String>,
    /// Story/product title after the series part, if any.
    pub title: Option<String>,
    pub volume: Option<u32>,
    /// Issue number as written without leading zeros (`12`, `12.1`).
    pub issue: Option<String>,
    /// `of N` after an issue number.
    pub issue_count: Option<u32>,
    pub year: Option<u16>,
    /// Canonical edition marker (`5e`, `2e`, `3.5e`, or a named edition key).
    pub edition: Option<String>,
    /// Letters glued to an edition marker (`PF` in `PF2e`), a system abbreviation.
    pub edition_prefix: Option<String>,
    /// TTRPG category (one of the canonical names in [`CATEGORIES`]).
    pub category: Option<String>,
    /// Publisher product code (`WTC 1234`, `PZO2101`).
    pub product_code: Option<String>,
    /// Bracketed groups that are neither noise nor a year (`Paizo`).
    pub tags: Vec<String>,
    /// Format of a comic named in brackets (`[TPB]`, `(HC)`, `(Digital)`), canonical
    /// (`TPB`, `Hardcover`, `Digital`, …). A tag (design §4.2), not a file name part.
    pub format: Option<String>,
    /// Character levels a TTRPG adventure is for (`Levels 1-5`, `lvl 3`), as
    /// `Levels 1–5` / `Level 3`.
    pub level_range: Option<String>,
    /// `series` is only the first ` - ` segment of a name without any number marker:
    /// a guess ("Wolverine - Origins" could be a series or a series and a title).
    pub series_guessed: bool,
}

/// TTRPG categories and the words that indicate them, as normalized phrases.
/// Longer phrases win over shorter ones; on equal length the earlier category wins.
pub const CATEGORIES: &[(&str, &[&str])] = &[
    (
        "Quickstarts",
        &[
            "quickstart",
            "quick start",
            "quickstart rules",
            "starter set",
            "starter kit",
            "starter box",
            "beginner box",
            "beginners box",
            "intro adventure",
            "free rpg day",
            "jumpstart",
            "jumpstart kit",
            "quickstart guide",
        ],
    ),
    (
        "Character Sheets",
        &[
            "character sheet",
            "character sheets",
            "char sheet",
            "charsheet",
            "charactersheet",
            "character record sheet",
            "character folio",
        ],
    ),
    (
        "Maps & Handouts",
        &[
            "maps",
            "map",
            "map pack",
            "map folio",
            "battle map",
            "battle maps",
            "battlemap",
            "battlemaps",
            "handouts",
            "handout",
            "player handouts",
            "tokens",
            "player maps",
            "gm maps",
        ],
    ),
    (
        "Bestiaries",
        &[
            "bestiary",
            "monster manual",
            "monster core",
            "monsters",
            "monster vault",
            "fiend folio",
            "creature codex",
            "tome of beasts",
            "malleus monstrorum",
            "alien archive",
            "creature collection",
            "monstrous manual",
        ],
    ),
    (
        "Core Rules",
        &[
            "core rulebook",
            "core rules",
            "core book",
            "corebook",
            "core",
            "rulebook",
            "rule book",
            "basic rules",
            "players handbook",
            "player handbook",
            "phb",
            "dungeon masters guide",
            "dungeon master guide",
            "dmg",
            "game masters guide",
            "gamemasters guide",
            "gamemastery guide",
            "keeper rulebook",
            "investigator handbook",
            "investigators handbook",
            "player core",
            "gm core",
            "rules cyclopedia",
            "core rules book",
            "complete rules",
            "basic set",
            "rules tome",
            "agents handbook",
            "core rulebook revised",
        ],
    ),
    (
        "Settings",
        &[
            "setting",
            "campaign setting",
            "gazetteer",
            "atlas",
            "world guide",
            "world book",
            "worldbook",
            "setting book",
        ],
    ),
    (
        "Adventures",
        &[
            "adventure",
            "adventures",
            "adventure path",
            "module",
            "modules",
            "scenario",
            "scenarios",
            "campaign",
            "one shot",
            "oneshot",
            "adventure anthology",
            "adventure collection",
        ],
    ),
    (
        "Supplements",
        &[
            "supplement",
            "sourcebook",
            "source book",
            "companion",
            "compendium",
            "expansion",
            "handbook",
            "guide to",
            "gm screen",
            "game master screen",
            "options",
            "player options",
            "players guide",
            "rules expansion",
        ],
    ),
];

macro_rules! regex {
    ($name:ident, $re:expr) => {
        fn $name() -> &'static Regex {
            static RE: OnceLock<Regex> = OnceLock::new();
            RE.get_or_init(|| Regex::new($re).expect("valid regex"))
        }
    };
}

regex!(re_ext, r"^(.+)\.([A-Za-z0-9]{1,5})$");
regex!(re_bracket, r"[\(\[\{]([^\)\]\}\(\[\{]*)[\)\]\}]");
regex!(re_year_group, r"^(1[89]\d\d|20\d\d)(?:[-./ ]\d{1,2}){0,2}$");
regex!(re_of_count, r"(?i)^of\s+(\d{1,4})$");
regex!(
    re_inline_noise,
    r"(?i)(?:^|[\s_\-])(c2c|digital|webrip|hq)\s*$"
);
regex!(re_c2c, r"(?i)\bc2c\b");
regex!(re_spaces, r"\s+");
regex!(re_dash, r"\s*[–—]\s*|\s+-+\s*|\s*-+\s+");
regex!(
    re_volume,
    r"(?i)(?:^|[\s,\-#(])(?:vol(?:ume)?\.?\s*|v\.?|tome\.?\s*|t|book\s+|bk\.?\s*)(\d{1,3})(?:$|[\s,\-)])"
);
regex!(re_issue_hash, r"#\s?(\d{1,4}(?:\.\d{1,2})?)\b");
regex!(
    re_issue_trailing,
    r"(?:^|\s)(\d{1,4}(?:\.\d)?)(?:\s+of\s+(\d{1,4}))?\s*$"
);
regex!(re_of_after, r"(?i)^\s*of\s+(\d{1,4})");
regex!(re_bare_year, r"(?:^|\s)(19[5-9]\d|20[0-3]\d)$");
regex!(re_edition_glued, r"(?i)\b([a-z]{2,5})(\d{1,2}(?:\.\d)?)e\b");
regex!(
    re_edition_number,
    r"(?i)(?:^|[^a-z0-9.])(\d{1,2}(?:\.\d)?)(?:st|nd|rd|th)?\s?(?:e|ed\.?|edition)(?:$|[^a-z0-9])"
);
regex!(
    re_edition_word,
    r"(?i)\b(first|second|third|fourth|fifth|sixth|seventh)\s+(?:edition|ed\b)"
);
regex!(
    re_edition_named,
    r"(?i)\b(\d{2}th\s+anniversary|revised|deluxe|adventure|remastered)\s+edition\b"
);
regex!(re_product_code, r"\b([A-Z]{2,5})[ \-]?(\d{3,6})\b");

/// Words that make a bracketed group (or the whole group) scan noise.
const NOISE_WORDS: &[&str] = &[
    "digital",
    "c2c",
    "webrip",
    "web",
    "hq",
    "hd",
    "lq",
    "scan",
    "scans",
    "scanned",
    "f",
    "fixed",
    "repack",
    "retail",
    "ocr",
    "ocrd",
    "english",
    "eng",
    "en",
    "covers",
    "cover",
    "bookmarked",
    "bookmarks",
    "hyperlinked",
    "linked",
    "printer friendly",
    "print friendly",
    "print",
    "optimized",
    "compressed",
    "high res",
    "low res",
    "hi res",
    "screen",
    "noads",
    "no ads",
    "complete",
    "dcp",
    "empire",
    "minutemen",
    "glorith",
    "nem",
    "danke",
    "pdf",
    "cbz",
    "cbr",
    "epub",
    "v2",
    "final",
];

/// Bracketed words naming a comic's format, normalized, and the canonical format.
const FORMATS: &[(&str, &str)] = &[
    ("tpb", "TPB"),
    ("tp", "TPB"),
    ("trade paperback", "TPB"),
    ("hc", "Hardcover"),
    ("hardcover", "Hardcover"),
    ("hardback", "Hardcover"),
    ("omnibus", "Omnibus"),
    ("digital", "Digital"),
    ("annual", "Annual"),
    ("one shot", "One-Shot"),
    ("oneshot", "One-Shot"),
    ("gn", "Graphic Novel"),
    ("ogn", "Graphic Novel"),
    ("graphic novel", "Graphic Novel"),
    ("deluxe", "Deluxe Edition"),
    ("deluxe edition", "Deluxe Edition"),
    ("absolute", "Absolute Edition"),
    ("absolute edition", "Absolute Edition"),
    ("compendium", "Compendium"),
];

/// The format a bracketed group names (`TPB`, `HC`, `Digital`, `Digital-Empire`).
fn detect_format(group: &str) -> Option<&'static str> {
    let norm = normalize_text(group);
    if let Some((_, format)) = FORMATS.iter().find(|(word, _)| *word == norm) {
        return Some(format);
    }
    // Scene tags: "(Digital-Empire)", "(digital) (Zone)".
    norm.strip_prefix("digital ")
        .filter(|rest| !rest.is_empty())
        .map(|_| "Digital")
}

regex!(
    re_level_range,
    r"(?i)\b(?:levels?|lvls?|lv)\.?\s*(\d{1,2})(?:\s*(?:-|–|to)\s*(\d{1,2}))?\b"
);
regex!(
    re_level_ordinal,
    r"(?i)\b(\d{1,2})(?:st|nd|rd|th)?\s*(?:-|–|to)\s*(\d{1,2})(?:st|nd|rd|th)?[\s-]*level\b"
);

/// `Levels 1-5`, `lvl 3`, `(1st-4th level)` → `Levels 1–5`, `Level 3`, `Levels 1–4`.
fn detect_level_range(texts: &[&str]) -> Option<String> {
    let range = |a: &str, b: Option<&str>| -> Option<String> {
        let a: u32 = a.parse().ok()?;
        match b.and_then(|b| b.parse::<u32>().ok()) {
            Some(b) if b > a && b <= 30 => Some(format!("Levels {a}–{b}")),
            Some(_) => None,
            None if (1..=30).contains(&a) => Some(format!("Level {a}")),
            None => None,
        }
    };
    texts.iter().find_map(|text| {
        if let Some(caps) = re_level_ordinal().captures(text) {
            return range(&caps[1], Some(&caps[2]));
        }
        let caps = re_level_range().captures(text)?;
        range(&caps[1], caps.get(2).map(|m| m.as_str()))
    })
}

/// Product-code prefixes that are really volume/issue words.
const NOT_PRODUCT_PREFIXES: &[&str] = &["VOL", "NO", "ISSUE", "PART", "BOOK", "TOME", "PAGE"];

fn is_noise_group(content: &str) -> bool {
    let lower = content.trim().to_lowercase();
    if lower.is_empty() {
        return true;
    }
    if lower.contains("scan")
        || lower.contains("rip")
        || lower.contains("empire")
        || lower.contains("dcp")
        || lower.starts_with("digital")
        || lower.ends_with("digital")
    {
        return true;
    }
    // Resolutions and sizes: 1080p, 4k, 300dpi, 25mb.
    let compact: String = lower.chars().filter(|c| !c.is_whitespace()).collect();
    let digits = compact.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = &compact[digits.len()..];
    if !digits.is_empty()
        && digits.chars().all(|c| c.is_ascii_digit())
        && matches!(unit, "p" | "k" | "dpi" | "mb" | "gb" | "covers")
    {
        return true;
    }
    // Version tags: v1, v1.2, rev3.
    let version = lower
        .strip_prefix("rev")
        .or_else(|| lower.strip_prefix('v'))
        .map(str::trim);
    if version.is_some_and(|v| {
        !v.is_empty()
            && v.chars().all(|c| c.is_ascii_digit() || c == '.')
            && v.starts_with(|c: char| c.is_ascii_digit())
            && v.contains('.')
    }) {
        return true;
    }
    // Scan groups are usually `Name-Name` without spaces (Zone-Empire, Minutemen-Slayer).
    if !lower.contains(' ')
        && lower.contains('-')
        && lower.chars().all(|c| c.is_alphanumeric() || c == '-')
        && !lower.chars().any(|c| c.is_ascii_digit())
    {
        return true;
    }
    let norm = normalize_text(&lower);
    norm.split(' ').all(|word| NOISE_WORDS.contains(&word)) || NOISE_WORDS.contains(&norm.as_str())
}

/// Strip a file extension (1–5 alphanumerics containing a letter).
fn strip_extension(name: &str) -> &str {
    match re_ext().captures(name) {
        Some(caps) if caps[2].chars().any(|c| c.is_ascii_alphabetic()) => {
            caps.get(1).map_or(name, |m| m.as_str())
        }
        _ => name,
    }
}

/// Collapse whitespace and trim separator junk from both ends.
fn tidy(text: &str) -> String {
    let collapsed = re_spaces().replace_all(text, " ");
    collapsed
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | ',' | '#' | ':' | ';'))
        .to_owned()
}

/// Parse a file name (with or without extension).
pub fn parse_filename(name: &str) -> ParsedName {
    let mut parsed = ParsedName::default();
    let stem = strip_extension(name.trim());
    let mut text = stem.replace('_', " ");

    // Bracketed groups: years, "of N", noise, or tags worth keeping.
    let mut groups = Vec::new();
    for caps in re_bracket().captures_iter(&text) {
        groups.push(caps[1].trim().to_owned());
    }
    text = re_bracket().replace_all(&text, " ").into_owned();
    for group in groups {
        if let Some(caps) = re_year_group().captures(&group) {
            if parsed.year.is_none() {
                parsed.year = caps[1].parse().ok();
            }
        } else if let Some(caps) = re_of_count().captures(&group) {
            parsed.issue_count = caps[1].parse().ok();
        } else if let Some(format) = detect_format(&group) {
            parsed.format.get_or_insert_with(|| format.to_owned());
        } else if !is_noise_group(&group) {
            parsed.tags.push(group);
        }
    }

    // Dot-separated names ("Spider-Man.v02.2019") use dots as spaces.
    if !text.trim().contains(' ') {
        let chars: Vec<char> = text.chars().collect();
        text = chars
            .iter()
            .enumerate()
            .map(|(i, &c)| {
                // Keep decimal dots ("3.5", "50.1") but not "v02.2019".
                let next_digits = chars[i + 1..]
                    .iter()
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                let between_digits =
                    i > 0 && chars[i - 1].is_ascii_digit() && (1..=2).contains(&next_digits);
                if c == '.' && !between_digits {
                    ' '
                } else {
                    c
                }
            })
            .collect();
    }
    text = re_c2c().replace_all(&text, " ").into_owned();
    while let Some(m) = re_inline_noise().find(&text) {
        text.truncate(m.start());
    }
    text = re_dash().replace_all(&text, " - ").into_owned();
    let cleaned = tidy(&text);
    parsed.cleaned = if cleaned.is_empty() {
        tidy(stem)
    } else {
        cleaned
    };
    parsed.segments = parsed
        .cleaned
        .split(" - ")
        .map(tidy)
        .filter(|s| !s.is_empty())
        .collect();

    detect_edition(&mut parsed);
    detect_numbers(&mut parsed);
    if parsed.year.is_none() {
        let first = parsed.segments.first().map(String::as_str).unwrap_or("");
        for candidate in [parsed.cleaned.as_str(), first] {
            if let Some(caps) = re_bare_year().captures(candidate) {
                let start = caps.get(1).map_or(0, |m| m.start());
                if !tidy(&candidate[..start]).is_empty() {
                    parsed.year = caps[1].parse().ok();
                    break;
                }
            }
        }
    }
    {
        let mut texts: Vec<&str> = vec![stem];
        texts.extend(parsed.tags.iter().map(String::as_str));
        parsed.level_range = detect_level_range(&texts);
    }
    parsed.category = detect_category(&parsed.cleaned);
    if parsed.category.is_none() {
        parsed.category = parsed.tags.iter().find_map(|t| detect_category(t));
    }
    let texts = std::iter::once(&parsed.cleaned).chain(parsed.tags.iter());
    parsed.product_code = texts
        .flat_map(|text| re_product_code().captures_iter(text))
        .find(|caps| !NOT_PRODUCT_PREFIXES.contains(&&caps[1]))
        .map(|caps| format!("{} {}", &caps[1], &caps[2]));
    parsed
}

fn detect_edition(parsed: &mut ParsedName) {
    let mut texts: Vec<&str> = vec![&parsed.cleaned];
    texts.extend(parsed.tags.iter().map(String::as_str));
    for text in texts {
        if let Some(caps) = re_edition_glued().captures(text) {
            let prefix = &caps[1];
            // "Vol2e"-like false positives are rare; skip words that are clearly not systems.
            if !matches!(
                prefix.to_ascii_lowercase().as_str(),
                "vol" | "issue" | "part"
            ) {
                parsed.edition = Some(format!("{}e", &caps[2]));
                parsed.edition_prefix = Some(prefix.to_owned());
                return;
            }
        }
        if let Some(caps) = re_edition_number().captures(text) {
            parsed.edition = Some(format!("{}e", &caps[1]));
            return;
        }
        if let Some(caps) = re_edition_word().captures(text) {
            parsed.edition = Some(edition_key(&format!("{} edition", &caps[1])));
            return;
        }
        if let Some(caps) = re_edition_named().captures(text) {
            parsed.edition = Some(edition_key(&caps[0]));
            return;
        }
    }
}

/// Volume and issue numbers, and the series/title split around them.
fn detect_numbers(parsed: &mut ParsedName) {
    let cleaned = parsed.cleaned.clone();
    // Where the series name ends and what follows the number.
    let mut marker: Option<(usize, usize)> = None;

    if let Some(caps) = re_volume().captures(&cleaned) {
        let number = caps.get(1).expect("group 1");
        let whole = caps.get(0).expect("group 0");
        let looks_like_edition = cleaned[number.end()..]
            .chars()
            .next()
            .is_some_and(|c| c.eq_ignore_ascii_case(&'e'));
        if !looks_like_edition {
            parsed.volume = number.as_str().parse().ok();
            marker = Some((whole.start(), number.end()));
        }
    }
    if let Some(caps) = re_issue_hash().captures(&cleaned) {
        let number = caps.get(1).expect("group 1");
        parsed.issue = Some(trim_zeros(number.as_str()));
        let start = caps.get(0).expect("group 0").start();
        if marker.is_none_or_after(start) {
            marker = Some((start, number.end()));
        } else {
            extend_marker(&mut marker, &cleaned, start, number.end());
        }
    } else {
        // A trailing number at the end of the first segment ("Saga 054").
        let first = parsed.segments.first().cloned().unwrap_or_default();
        let head_end = cleaned.find(" - ").unwrap_or(cleaned.len());
        if let Some(caps) = re_issue_trailing().captures(&first) {
            let number = caps.get(1).expect("group 1");
            let digits = number.as_str();
            let int_part = digits.split('.').next().unwrap_or(digits);
            let plausible = int_part.len() <= 3 || int_part.starts_with('0');
            let before = tidy(&first[..number.start()]);
            let after_volume = marker.is_some_and(|(_, end)| end >= number.end());
            let is_edition = first[number.end()..].trim_start().starts_with(['e', 'E']);
            if plausible && !before.is_empty() && !after_volume && !is_edition {
                parsed.issue = Some(trim_zeros(digits));
                if let Some(count) = caps.get(2) {
                    parsed.issue_count = count.as_str().parse().ok();
                }
                // The first segment starts at offset 0 of `cleaned`.
                debug_assert!(first.len() <= head_end);
                if marker.is_none() {
                    marker = Some((number.start(), number.end()));
                } else {
                    // "The Invisibles v1 001": the issue right after the volume is no
                    // part of the title.
                    extend_marker(&mut marker, &cleaned, number.start(), number.end());
                }
            }
        }
        // An issue number ending the last segment ("Wolverine - Origins 001",
        // "Y - The Last Man 001"): the whole name before it is the series.
        if parsed.issue.is_none() && marker.is_none() && parsed.segments.len() >= 2 {
            let offset = cleaned.rfind(" - ").map_or(0, |i| i + 3);
            let last = &cleaned[offset..];
            if let Some(caps) = re_issue_trailing().captures(last) {
                let number = caps.get(1).expect("group 1");
                let digits = number.as_str();
                let int_part = digits.split('.').next().unwrap_or(digits);
                let plausible = int_part.len() <= 3 || int_part.starts_with('0');
                let is_year = re_bare_year().is_match(last) && int_part.len() == 4;
                if plausible && !is_year && !tidy(&last[..number.start()]).is_empty() {
                    parsed.issue = Some(trim_zeros(digits));
                    if let Some(count) = caps.get(2) {
                        parsed.issue_count = count.as_str().parse().ok();
                    }
                    marker = Some((offset + number.start(), offset + number.end()));
                }
            }
        }
    }
    if parsed.issue_count.is_none() {
        if let Some((_, end)) = marker {
            if let Some(caps) = re_of_after().captures(&cleaned[end..]) {
                parsed.issue_count = caps[1].parse().ok();
            }
        }
    }

    match marker {
        Some((start, end)) => {
            let series = tidy(&cleaned[..start]);
            let series = strip_trailing_year(&series);
            parsed.series = (!series.is_empty()).then_some(series);
            let mut rest = cleaned[end..].to_owned();
            if let Some(m) = re_of_after().find(&rest) {
                rest = rest[m.end()..].to_owned();
            }
            let rest = tidy(&rest);
            parsed.title = (!rest.is_empty()).then_some(rest);
        }
        None if parsed.segments.len() >= 2 => {
            parsed.series = Some(strip_trailing_year(&parsed.segments[0]));
            parsed.title = Some(parsed.segments[1..].join(" - "));
            parsed.series_guessed = true;
        }
        None => {
            let series = strip_trailing_year(&parsed.cleaned);
            parsed.series = (!series.is_empty()).then_some(series);
        }
    }
}

/// Let the series marker also cover a number at `start..end` that follows it with only
/// spaces in between (`v1 001`, `v2 #3`).
fn extend_marker(marker: &mut Option<(usize, usize)>, cleaned: &str, start: usize, end: usize) {
    if let Some((from, to)) = *marker {
        if to <= start && cleaned[to..start].trim().is_empty() {
            *marker = Some((from, end));
        }
    }
}

trait MarkerExt {
    fn is_none_or_after(&self, start: usize) -> bool;
}

impl MarkerExt for Option<(usize, usize)> {
    fn is_none_or_after(&self, start: usize) -> bool {
        match self {
            None => true,
            Some((existing, _)) => *existing > start,
        }
    }
}

fn strip_trailing_year(text: &str) -> String {
    match re_bare_year().captures(text) {
        Some(caps) => {
            let start = caps.get(1).map_or(text.len(), |m| m.start());
            let head = tidy(&text[..start]);
            if head.is_empty() {
                text.to_owned()
            } else {
                head
            }
        }
        None => text.to_owned(),
    }
}

fn trim_zeros(number: &str) -> String {
    let trimmed = number.trim_start_matches('0');
    if trimmed.is_empty() || trimmed.starts_with('.') {
        format!("0{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

/// The TTRPG category a text mentions, by the longest matching phrase.
pub fn detect_category(text: &str) -> Option<String> {
    let norm = normalize_text(text);
    let words: Vec<&str> = norm.split(' ').filter(|w| !w.is_empty()).collect();
    let mut best: Option<(usize, usize, &str)> = None; // (phrase words, priority, category)
    for (priority, (category, phrases)) in CATEGORIES.iter().enumerate() {
        for phrase in *phrases {
            let phrase_words: Vec<&str> = phrase.split(' ').collect();
            let n = phrase_words.len();
            let found = words.windows(n).any(|w| w == phrase_words.as_slice());
            if found {
                let better = match best {
                    None => true,
                    Some((len, prio, _)) => n > len || (n == len && priority < prio),
                };
                if better {
                    best = Some((n, priority, category));
                }
            }
        }
    }
    best.map(|(_, _, category)| category.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected values for one file name; `None` fields are not checked.
    #[derive(Default)]
    struct Case {
        name: &'static str,
        cleaned: Option<&'static str>,
        series: Option<&'static str>,
        title: Option<&'static str>,
        volume: Option<u32>,
        issue: Option<&'static str>,
        year: Option<u16>,
        edition: Option<&'static str>,
        prefix: Option<&'static str>,
        category: Option<&'static str>,
        code: Option<&'static str>,
        tags: Option<&'static [&'static str]>,
        no_volume: bool,
        no_issue: bool,
        no_edition: bool,
        no_category: bool,
    }

    #[test]
    fn formats_and_level_ranges_in_names() {
        let format = |name: &str| parse_filename(name).format;
        assert_eq!(format("Saga v01 [TPB].cbz").as_deref(), Some("TPB"));
        assert_eq!(
            format("Saga v01 (HC) (2014).cbz").as_deref(),
            Some("Hardcover")
        );
        assert_eq!(
            format("Batman 001 (2016) (Digital) (Zone-Empire).cbr").as_deref(),
            Some("Digital")
        );
        assert_eq!(
            format("Paper Girls v01 (2016) (digital-Empire).cbz").as_deref(),
            Some("Digital")
        );
        assert_eq!(
            format("X-Men Omnibus v01 (Omnibus).cbz").as_deref(),
            Some("Omnibus")
        );
        assert_eq!(format("Saga v01 (2012).cbz"), None);
        // A format is no tag, and the name parses as before.
        let p = parse_filename("Saga v01 [TPB] (2012).cbz");
        assert!(p.tags.is_empty());
        assert_eq!(
            (p.series.as_deref(), p.volume, p.year),
            (Some("Saga"), Some(1), Some(2012))
        );

        let levels = |name: &str| parse_filename(name).level_range;
        assert_eq!(
            levels("Lost Mine of Phandelver (Levels 1-5).pdf").as_deref(),
            Some("Levels 1–5")
        );
        assert_eq!(
            levels("The Hidden Shrine lvl 3.pdf").as_deref(),
            Some("Level 3")
        );
        assert_eq!(
            levels("Sunless Citadel (1st-3rd level).pdf").as_deref(),
            Some("Levels 1–3")
        );
        assert_eq!(levels("Player's Handbook 5e.pdf"), None);
    }

    #[test]
    fn an_issue_after_the_volume_is_not_a_title() {
        for name in [
            "The Invisibles v1 001 [Morrison & Yeowell].cbr",
            "The Invisibles v1 09.cbr",
            "Saga v2 #3.cbz",
        ] {
            assert_eq!(parse_filename(name).title, None, "{name}");
        }
        // An EPUB title, with its colon turned into a dash as analysis does.
        let p = parse_filename("Locke & Key, Vol. 2 - Head Games");
        assert_eq!(p.volume, Some(2));
        assert_eq!(p.title.as_deref(), Some("Head Games"));
        let p = parse_filename("Saga v2 #3 - The War.cbz");
        assert_eq!(p.issue.as_deref(), Some("3"));
        assert_eq!(p.title.as_deref(), Some("The War"));
    }

    fn check(case: &Case) {
        let p = parse_filename(case.name);
        let n = case.name;
        if let Some(v) = case.cleaned {
            assert_eq!(p.cleaned, v, "cleaned of {n}");
        }
        if let Some(v) = case.series {
            assert_eq!(p.series.as_deref(), Some(v), "series of {n}");
        }
        if let Some(v) = case.title {
            assert_eq!(p.title.as_deref(), Some(v), "title of {n}");
        }
        if let Some(v) = case.volume {
            assert_eq!(p.volume, Some(v), "volume of {n}");
        }
        if let Some(v) = case.issue {
            assert_eq!(p.issue.as_deref(), Some(v), "issue of {n}");
        }
        if let Some(v) = case.year {
            assert_eq!(p.year, Some(v), "year of {n}");
        }
        if let Some(v) = case.edition {
            assert_eq!(p.edition.as_deref(), Some(v), "edition of {n}");
        }
        if let Some(v) = case.prefix {
            assert_eq!(
                p.edition_prefix.as_deref(),
                Some(v),
                "edition prefix of {n}"
            );
        }
        if let Some(v) = case.category {
            assert_eq!(p.category.as_deref(), Some(v), "category of {n}");
        }
        if let Some(v) = case.code {
            assert_eq!(p.product_code.as_deref(), Some(v), "product code of {n}");
        }
        if let Some(v) = case.tags {
            assert_eq!(p.tags, v, "tags of {n}");
        }
        if case.no_volume {
            assert_eq!(p.volume, None, "no volume in {n}");
        }
        if case.no_issue {
            assert_eq!(p.issue, None, "no issue in {n}");
        }
        if case.no_edition {
            assert_eq!(p.edition, None, "no edition in {n}");
        }
        if case.no_category {
            assert_eq!(p.category, None, "no category in {n}");
        }
    }

    #[test]
    fn issue_numbers_ending_the_last_segment() {
        for (name, series, issue) in [
            ("Wolverine - Origins 001.cbz", "Wolverine - Origins", "1"),
            (
                "Batman - Year One 001 (of 004).cbz",
                "Batman - Year One",
                "1",
            ),
            ("Y - The Last Man 001.cbz", "Y - The Last Man", "1"),
        ] {
            let p = parse_filename(name);
            assert_eq!(p.series.as_deref(), Some(series), "{name}");
            assert_eq!(p.issue.as_deref(), Some(issue), "{name}");
            assert!(!p.series_guessed);
        }
        let p = parse_filename("Wolverine - Origins.cbz");
        assert_eq!(p.series.as_deref(), Some("Wolverine"));
        assert!(p.series_guessed);
    }

    #[test]
    fn comic_names() {
        let cases = [
            Case {
                name: "Saga v01 (2012) (Digital) (Zone-Empire).cbz",
                cleaned: Some("Saga v01"),
                series: Some("Saga"),
                volume: Some(1),
                year: Some(2012),
                tags: Some(&[]),
                ..Case::default()
            },
            Case {
                name: "Batman 001 (2016) (2 covers) (Digital) (Zone-Empire).cbr",
                cleaned: Some("Batman 001"),
                series: Some("Batman"),
                issue: Some("1"),
                year: Some(2016),
                no_volume: true,
                tags: Some(&[]),
                ..Case::default()
            },
            Case {
                name: "The Invisibles v1 001 [Morrison & Yeowell].cbr",
                series: Some("The Invisibles"),
                volume: Some(1),
                issue: Some("1"),
                ..Case::default()
            },
            Case {
                name: "The Invisibles v1 09.cbr",
                series: Some("The Invisibles"),
                volume: Some(1),
                issue: Some("9"),
                ..Case::default()
            },
            Case {
                name: "Locke & Key - Vol 02 - Head Games.epub",
                series: Some("Locke & Key"),
                title: Some("Head Games"),
                volume: Some(2),
                ..Case::default()
            },
            Case {
                name: "Locke & Key v02 - Head Games.epub",
                series: Some("Locke & Key"),
                title: Some("Head Games"),
                volume: Some(2),
                ..Case::default()
            },
            Case {
                name:
                    "The Walking Dead v01 - Days Gone Bye (2004) (digital) (Minutemen-Slayer).cbz",
                series: Some("The Walking Dead"),
                title: Some("Days Gone Bye"),
                volume: Some(1),
                year: Some(2004),
                ..Case::default()
            },
            Case {
                name: "Spider-Man_v02_(2019)_(digital)_(Minutemen-Slayer).cbz",
                cleaned: Some("Spider-Man v02"),
                series: Some("Spider-Man"),
                volume: Some(2),
                year: Some(2019),
                ..Case::default()
            },
            Case {
                name: "Spider-Man.v02.2019.cbz",
                series: Some("Spider-Man"),
                volume: Some(2),
                year: Some(2019),
                ..Case::default()
            },
            Case {
                name: "Saga Vol. 3 (2014).cbz",
                series: Some("Saga"),
                volume: Some(3),
                year: Some(2014),
                ..Case::default()
            },
            Case {
                name: "Saga - Volume 4.cbz",
                series: Some("Saga"),
                volume: Some(4),
                ..Case::default()
            },
            Case {
                name: "Asterix T03 - Asterix chez les Goths.cbz",
                series: Some("Asterix"),
                volume: Some(3),
                title: Some("Asterix chez les Goths"),
                ..Case::default()
            },
            Case {
                name: "Blacksad Tome 2.cbz",
                series: Some("Blacksad"),
                volume: Some(2),
                ..Case::default()
            },
            Case {
                name: "Invincible #012 (2004).cbz",
                series: Some("Invincible"),
                issue: Some("12"),
                year: Some(2004),
                ..Case::default()
            },
            Case {
                name: "Spider-Man 2099 001 (2015).cbz",
                series: Some("Spider-Man 2099"),
                issue: Some("1"),
                ..Case::default()
            },
            Case {
                name: "Watchmen 03 of 12 (1986).cbz",
                series: Some("Watchmen"),
                issue: Some("3"),
                year: Some(1986),
                ..Case::default()
            },
            Case {
                name: "Hawkeye 002 (of 6) (2012).cbz",
                series: Some("Hawkeye"),
                issue: Some("2"),
                ..Case::default()
            },
            Case {
                name: "Paper Girls v01 (2016) (Digital) (Zone-Empire).cbz",
                series: Some("Paper Girls"),
                volume: Some(1),
                ..Case::default()
            },
            Case {
                name: "Monstress_v05_c2c.cbz",
                cleaned: Some("Monstress v05"),
                series: Some("Monstress"),
                volume: Some(5),
                ..Case::default()
            },
            Case {
                name: "Hellboy - Seed of Destruction (1994).pdf",
                series: Some("Hellboy"),
                title: Some("Seed of Destruction"),
                year: Some(1994),
                no_volume: true,
                no_issue: true,
                ..Case::default()
            },
            Case {
                name: "Maus.epub",
                cleaned: Some("Maus"),
                series: Some("Maus"),
                no_volume: true,
                no_issue: true,
                ..Case::default()
            },
            Case {
                name: "Berserk Volume 41 [1080p] (Dark Horse).cbz",
                series: Some("Berserk"),
                volume: Some(41),
                tags: Some(&["Dark Horse"]),
                ..Case::default()
            },
            Case {
                name: "One Piece v100 (2021) (Digital) (danke-Empire).cbz",
                series: Some("One Piece"),
                volume: Some(100),
                ..Case::default()
            },
            Case {
                name: "Batman #50.1 (2018).cbz",
                issue: Some("50.1"),
                series: Some("Batman"),
                ..Case::default()
            },
            Case {
                name: "Usagi Yojimbo Book 05 - Lone Goat and Kid.cbz",
                series: Some("Usagi Yojimbo"),
                volume: Some(5),
                title: Some("Lone Goat and Kid"),
                ..Case::default()
            },
            Case {
                name: "Sandman v01 - Preludes & Nocturnes (Vertigo) (1991).cbz",
                series: Some("Sandman"),
                title: Some("Preludes & Nocturnes"),
                tags: Some(&["Vertigo"]),
                ..Case::default()
            },
            Case {
                name: "Y.The.Last.Man.v01.cbz",
                series: Some("Y The Last Man"),
                volume: Some(1),
                ..Case::default()
            },
            Case {
                name: "Batman  Year One  (1987) [HQ].cbz",
                cleaned: Some("Batman Year One"),
                no_issue: true,
                ..Case::default()
            },
        ];
        for case in &cases {
            check(case);
        }
    }

    #[test]
    fn ttrpg_names() {
        let cases = [
            Case {
                name: "D&D 5E - Player's Handbook.pdf",
                cleaned: Some("D&D 5E - Player's Handbook"),
                edition: Some("5e"),
                category: Some("Core Rules"),
                no_volume: true,
                no_issue: true,
                ..Case::default()
            },
            Case {
                name: "PF2e Core Rulebook (Paizo).pdf",
                edition: Some("2e"),
                prefix: Some("PF"),
                category: Some("Core Rules"),
                tags: Some(&["Paizo"]),
                ..Case::default()
            },
            Case {
                name: "CoC 7th Ed - Keeper Rulebook.pdf",
                edition: Some("7e"),
                category: Some("Core Rules"),
                ..Case::default()
            },
            Case {
                name: "Blades in the Dark - Quickstart.pdf",
                category: Some("Quickstarts"),
                no_edition: true,
                ..Case::default()
            },
            Case {
                name: "Dungeons_and_Dragons_5e_Monster_Manual.pdf",
                cleaned: Some("Dungeons and Dragons 5e Monster Manual"),
                edition: Some("5e"),
                category: Some("Bestiaries"),
                ..Case::default()
            },
            Case {
                name: "Pathfinder 2nd Edition - Bestiary 2.pdf",
                edition: Some("2e"),
                category: Some("Bestiaries"),
                ..Case::default()
            },
            Case {
                name: "Shadowrun Sixth Edition Core Rulebook.pdf",
                edition: Some("6e"),
                category: Some("Core Rules"),
                ..Case::default()
            },
            Case {
                name: "D&D 3.5e - Dungeon Master's Guide.pdf",
                edition: Some("3.5e"),
                category: Some("Core Rules"),
                ..Case::default()
            },
            Case {
                name: "AD&D 2nd Ed - Monstrous Manual (TSR 2140).pdf",
                edition: Some("2e"),
                category: Some("Bestiaries"),
                code: Some("TSR 2140"),
                ..Case::default()
            },
            Case {
                name: "WTC 1234 - Tomb of Annihilation.pdf",
                code: Some("WTC 1234"),
                no_edition: true,
                ..Case::default()
            },
            Case {
                name: "PZO2101 Pathfinder Core Rulebook.pdf",
                code: Some("PZO 2101"),
                category: Some("Core Rules"),
                ..Case::default()
            },
            Case {
                name: "Curse of Strahd - Maps.zip",
                category: Some("Maps & Handouts"),
                ..Case::default()
            },
            Case {
                name: "Curse of Strahd.pdf",
                no_category: true,
                no_edition: true,
                no_volume: true,
                ..Case::default()
            },
            Case {
                name: "Mothership 1e - Player's Survival Guide.pdf",
                edition: Some("1e"),
                no_issue: true,
                ..Case::default()
            },
            Case {
                name: "Call of Cthulhu - Masks of Nyarlathotep.pdf",
                no_category: true,
                no_edition: true,
                ..Case::default()
            },
            Case {
                name: "Starfinder - Alien Archive.pdf",
                category: Some("Bestiaries"),
                ..Case::default()
            },
            Case {
                name: "Vampire The Masquerade 20th Anniversary Edition.pdf",
                edition: Some("20th anniversary edition"),
                ..Case::default()
            },
            Case {
                name: "Savage Worlds Adventure Edition - Core Rules.pdf",
                edition: Some("adventure edition"),
                category: Some("Core Rules"),
                ..Case::default()
            },
            Case {
                name: "Cyberpunk RED Core Rulebook.pdf",
                category: Some("Core Rules"),
                no_edition: true,
                ..Case::default()
            },
            Case {
                name: "GURPS 4e Basic Set Characters.pdf",
                edition: Some("4e"),
                ..Case::default()
            },
            Case {
                name: "Old-School Essentials - Classic Fantasy Rules Tome.pdf",
                no_edition: true,
                ..Case::default()
            },
            Case {
                name: "DCC RPG - Character Sheet.pdf",
                category: Some("Character Sheets"),
                ..Case::default()
            },
            Case {
                name: "Forbidden Lands - Gamemasters Guide.pdf",
                category: Some("Core Rules"),
                ..Case::default()
            },
            Case {
                name: "Eberron - Rising from the Last War (Campaign Setting) [Hyperlinked].pdf",
                category: Some("Settings"),
                tags: Some(&["Campaign Setting"]),
                ..Case::default()
            },
            Case {
                name: "Xanathar's Guide to Everything.pdf",
                category: Some("Supplements"),
                ..Case::default()
            },
            Case {
                name: "Lost Mine of Phandelver (Starter Set Adventure).pdf",
                category: Some("Quickstarts"),
                ..Case::default()
            },
            Case {
                name: "Pathfinder.Adventure.Path.145.pdf",
                category: Some("Adventures"),
                ..Case::default()
            },
            Case {
                name: "WFRP4e - Enemy Within Vol. 1.pdf",
                edition: Some("4e"),
                prefix: Some("WFRP"),
                volume: Some(1),
                ..Case::default()
            },
            Case {
                name: "OSR - Into the Odd (v1.2).pdf",
                tags: Some(&[]),
                no_edition: true,
                ..Case::default()
            },
            Case {
                name: "Monster Manual 2014.pdf",
                year: Some(2014),
                category: Some("Bestiaries"),
                no_issue: true,
                ..Case::default()
            },
            Case {
                name: "Fifth Edition Fantasy - The Lost Temple.pdf",
                edition: Some("5e"),
                ..Case::default()
            },
            Case {
                name: "Delta Green - Agent's Handbook (Arc Dream).pdf",
                tags: Some(&["Arc Dream"]),
                category: Some("Core Rules"),
                ..Case::default()
            },
        ];
        for case in &cases {
            check(case);
        }
    }

    #[test]
    fn edge_cases_never_panic() {
        for name in [
            "",
            ".",
            ".pdf",
            "()",
            "[(]",
            "----",
            "#",
            "v",
            "Vol.",
            "2019",
            "(2019).pdf",
            "ü¨.cbz",
            "a - - b",
            "名探偵コナン 第01巻.cbz",
            "x #",
        ] {
            let parsed = parse_filename(name);
            assert!(!parsed.cleaned.contains("  "), "{name:?}");
        }
        assert_eq!(parse_filename("(2019).pdf").cleaned, "(2019)");
    }

    #[test]
    fn categories_prefer_longer_phrases() {
        assert_eq!(
            detect_category("Campaign Setting").as_deref(),
            Some("Settings")
        );
        assert_eq!(
            detect_category("Adventure Path").as_deref(),
            Some("Adventures")
        );
        assert_eq!(
            detect_category("Monster Manual").as_deref(),
            Some("Bestiaries")
        );
        assert_eq!(
            detect_category("Players Handbook").as_deref(),
            Some("Core Rules")
        );
        assert_eq!(detect_category("Tomb of Annihilation"), None);
    }
}
