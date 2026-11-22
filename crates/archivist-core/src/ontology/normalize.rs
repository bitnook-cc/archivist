//! Text normalization and fuzzy similarity for matching extracted values against
//! ontology nodes and aliases (design §6.2).

use std::sync::OnceLock;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

/// Lower-case, compatibility-normalized text without Latin accents, with `&` spelled
/// out as `and`, apostrophes dropped (`Player's` → `players`) and every other run of
/// punctuation or whitespace collapsed to one space. Dots between digits are kept
/// (`3.5e`).
///
/// Only the Latin combining accents (U+0300–U+036F) are removed (`Glénat` = `Glenat`);
/// other marks are part of their word and are recomposed (NFC), so `ガンダム` ≠
/// `カンタム`, `ばば` ≠ `はは` and `हिंदी` stays whole.
///
/// This is the form used for spotting known names inside longer text.
pub fn normalize_text(text: &str) -> String {
    let mut base = ' ';
    let stripped: String = text
        .nfkd()
        .filter(|&c| {
            if !is_combining_mark(c) {
                base = c;
                return true;
            }
            !(('\u{300}'..='\u{36f}').contains(&c) && strips_accent(base, c))
        })
        .collect();
    let chars: Vec<char> = stripped.nfc().flat_map(char::to_lowercase).collect();
    let mut out = String::with_capacity(chars.len());
    let mut pending_space = false;
    for (i, &c) in chars.iter().enumerate() {
        let keep_dot = c == '.'
            && i > 0
            && chars[i - 1].is_ascii_digit()
            && chars.get(i + 1).is_some_and(char::is_ascii_digit);
        if c.is_alphanumeric() || is_combining_mark(c) || keep_dot {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        } else if c == '&' || c == '+' {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(if c == '&' { "and" } else { "plus" });
            pending_space = true;
        } else if matches!(c, '\'' | '’' | '‘' | '`' | '´') {
            // Dropped without a break: "Player's" → "players".
        } else {
            pending_space = true;
        }
    }
    out
}

/// Whether the combining accent `mark` is dropped from the letter `base`. Cyrillic
/// letters keep the breve and the diaeresis that make them letters of their own
/// (`й` ≠ `и`, `ї` ≠ `і`, review C33), except `ё`, commonly written `е`.
fn strips_accent(base: char, mark: char) -> bool {
    let cyrillic = ('\u{400}'..='\u{4ff}').contains(&base);
    if !cyrillic {
        return true;
    }
    match mark {
        '\u{306}' => false,
        '\u{308}' => matches!(base, 'е' | 'Е'),
        _ => true,
    }
}

/// Version of [`normalize_name`]: stored aliases made by an older version are
/// renewed by [`super::renormalize_aliases`].
pub(crate) const NORMALIZE_VERSION: i64 = 2;

/// [`normalize_name`] as version 1 made it: every combining accent in U+0300–U+036F
/// dropped, Cyrillic letters included (`й` → `и`).
pub(crate) fn normalize_name_v1(text: &str) -> String {
    let stripped: String = text
        .nfkd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect();
    normalize_name(&stripped)
}

/// [`normalize_text`] plus a leading article stripped (`The Walking Dead` →
/// `walking dead`). This is the form stored in `node_aliases`.
pub fn normalize_name(text: &str) -> String {
    let norm = normalize_text(text);
    match norm.strip_prefix("the ") {
        Some(rest) if !rest.is_empty() => rest.to_owned(),
        _ => norm,
    }
}

/// Canonical key for an edition marker: `5E`, `5th Edition`, `Fifth Edition`, `5th ed.`
/// → `5e`; `3.5` → `3.5e`. Other values are returned as [`normalize_name`] gives them
/// (`V5` → `v5`, `RED` → `red`).
pub fn edition_key(text: &str) -> String {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r"^(?:(\d{1,2}(?:\.\d)?)(?:st|nd|rd|th)?\s?(?:e|ed|edition)?|(first|second|third|fourth|fifth|sixth|seventh|eighth)\s(?:ed|edition))$",
        )
        .expect("valid regex")
    });
    let norm = normalize_name(text);
    let Some(caps) = re.captures(&norm) else {
        return norm;
    };
    if let Some(number) = caps.get(1) {
        return format!("{}e", number.as_str());
    }
    let ordinal = match caps.get(2).map(|m| m.as_str()) {
        Some("first") => 1,
        Some("second") => 2,
        Some("third") => 3,
        Some("fourth") => 4,
        Some("fifth") => 5,
        Some("sixth") => 6,
        Some("seventh") => 7,
        _ => 8,
    };
    format!("{ordinal}e")
}

/// Similarity of two normalized names in `0..=1`: the better of the normalized
/// Levenshtein similarity of the strings as given and with their words sorted (so word
/// order does not matter). Very short names only match exactly.
///
/// Names that differ in a number ("Black Hunter 939" / "439") or by a whole word
/// ("Spider-Woman" / "Spider-Man") are different names, not typos: 0. Words are compared
/// pairwise (in order or sorted), and each differing pair must itself be a near match.
pub fn similarity(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    if a.chars().count() <= 4 || b.chars().count() <= 4 {
        return 0.0;
    }
    let squash = |s: &str| s.replace(' ', "");
    if squash(a) == squash(b) {
        return 0.95; // "spiderman" / "spider man"
    }
    fn numbers(s: &str) -> Vec<&str> {
        let mut n: Vec<&str> = s
            .split(' ')
            .filter(|w| w.chars().any(|c| c.is_ascii_digit()))
            .collect();
        n.sort_unstable();
        n
    }
    if numbers(a) != numbers(b) {
        return 0.0;
    }
    let words_a: Vec<&str> = a.split(' ').collect();
    let words_b: Vec<&str> = b.split(' ').collect();
    if words_a.len() != words_b.len() {
        return 0.0; // a word added or missing
    }
    fn sorted<'a>(words: &[&'a str]) -> Vec<&'a str> {
        let mut words = words.to_vec();
        words.sort_unstable();
        words
    }
    let word_score = |x: &[&str], y: &[&str]| -> f64 {
        let near = x.iter().zip(y).all(|(p, q)| {
            p == q
                || (p.chars().count() > 3
                    && strsim::normalized_levenshtein(p, q) >= WORD_SIMILARITY)
        });
        if near {
            strsim::normalized_levenshtein(&x.join(" "), &y.join(" "))
        } else {
            0.0
        }
    };
    // Reordered words are similar, not equal ("Batman Superman" / "Superman Batman"):
    // they stay a fuzzy match (review C19).
    let reordered = word_score(&sorted(&words_a), &sorted(&words_b)).min(REORDERED);
    word_score(&words_a, &words_b).max(reordered)
}

/// Highest similarity of two names that only differ in word order.
const REORDERED: f64 = 0.95;

/// Least similarity of two differing words for a fuzzy name match (one typo in a word
/// of five or more letters).
const WORD_SIMILARITY: f64 = 0.75;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similar_names_that_are_different_names() {
        let n = |s: &str| normalize_text(s);
        assert_eq!(
            similarity(&n("Black Hunter 939"), &n("Black Hunter 439")),
            0.0
        );
        assert_eq!(
            similarity(&n("Ultimate Spider-Woman"), &n("Ultimate Spider-Man")),
            0.0
        );
        assert_eq!(similarity(&n("Saga Deluxe"), &n("Saga")), 0.0);
        assert!(similarity(&n("Daredevl"), &n("Daredevil")) >= 0.88);
        assert!(similarity(&n("Handbook Players"), &n("Players Handbook")) >= 0.88);
        // Similar, not the same name (review C19).
        assert!(similarity(&n("Superman Batman"), &n("Batman Superman")) < 1.0);
        assert!(similarity(&n("Spiderman"), &n("Spider-Man")) >= 0.88);
    }

    #[test]
    fn text_is_normalized() {
        assert_eq!(normalize_text("Dungeons & Dragons"), "dungeons and dragons");
        assert_eq!(normalize_text("D&D 5E"), "d and d 5e");
        assert_eq!(normalize_text("Player's Handbook"), "players handbook");
        assert_eq!(normalize_text("Player’s  Handbook!"), "players handbook");
        assert_eq!(normalize_text("Spider-Man"), "spider man");
        assert_eq!(normalize_text("D&D 3.5e"), "d and d 3.5e");
        assert_eq!(normalize_text("Vol. 3"), "vol 3");
        assert_eq!(normalize_text("Glénat"), "glenat");
        // Letters of their own in Cyrillic (review C33); `ё` is commonly `е`.
        assert_ne!(normalize_text("Йошкар"), normalize_text("Иошкар"));
        assert_ne!(normalize_text("Їжак"), normalize_text("Іжак"));
        assert_eq!(normalize_text("Ёлка"), normalize_text("Елка"));
        assert_eq!(normalize_text("Ｆｕｌｌｗｉｄｔｈ"), "fullwidth");
        assert_eq!(normalize_text("Boom! Studios"), "boom studios");
        assert_eq!(normalize_text("  "), "");
    }

    #[test]
    fn non_latin_marks_are_kept() {
        // Review C7: these pairs differ only in marks and are different names.
        assert_ne!(normalize_name("ガンダム"), normalize_name("カンタム"));
        assert_ne!(normalize_name("ばば"), normalize_name("はは"));
        assert_eq!(normalize_name("हिंदी"), "हिंदी");
        assert_eq!(normalize_name("ガンダム"), "ガンダム");
        assert_eq!(normalize_name("Glénat"), normalize_name("Glenat"));
        assert_eq!(normalize_name("Ｇｌéｎａｔ"), "glenat");
        // A decomposed kana (カ + U+3099) equals the precomposed one.
        assert_eq!(
            normalize_name("\u{30ab}\u{3099}"),
            normalize_name("\u{30ac}")
        );
    }

    #[test]
    fn names_drop_leading_articles() {
        assert_eq!(normalize_name("The Walking Dead"), "walking dead");
        assert_eq!(
            normalize_name("Vampire: The Masquerade"),
            "vampire the masquerade"
        );
        assert_eq!(normalize_name("The"), "the");
    }

    #[test]
    fn editions_have_canonical_keys() {
        for raw in [
            "5e",
            "5E",
            "5th Edition",
            "Fifth Edition",
            "5th ed.",
            "5 ed",
            "5",
        ] {
            assert_eq!(edition_key(raw), "5e", "{raw}");
        }
        assert_eq!(edition_key("2nd Edition"), "2e");
        assert_eq!(edition_key("3.5"), "3.5e");
        assert_eq!(edition_key("3.5e"), "3.5e");
        assert_eq!(edition_key("V5"), "v5");
        assert_eq!(edition_key("RED"), "red");
    }

    #[test]
    fn similarity_tolerates_typos_and_order() {
        assert!(similarity("dungeons and dragons", "dungeon and dragons") > 0.9);
        // Reordered words: similar, not equal (review C19).
        assert_eq!(
            similarity("dragons and dungeons", "dungeons and dragons"),
            REORDERED
        );
        assert!(similarity("spider man", "spider woman") < 0.88);
        assert!(similarity("avengers", "new avengers") < 0.88);
        assert_eq!(similarity("saga", "sage"), 0.0);
    }
}
