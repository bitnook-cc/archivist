//! Text clean-up at extraction (`docs/indexing.md` §3.1). The cleaned text is what is
//! stored, searched, shown in snippets and later sent to a model, so search and
//! snippets always agree.
//!
//! Every page of a PDF goes through these rules, in this order ([`clean_document`]):
//!
//! 1. **Unicode** ([`normalize`]): NFKC (ligatures `ﬁ` → `fi`, full-width forms), which
//!    FTS5's tokenizer does not fold; soft hyphens and zero-width characters removed;
//!    control characters other than newline and tab removed; `\r\n` / `\r` → `\n`.
//! 2. **Storefront watermarks** ([`watermark_keys`]): a line among the
//!    [`WATERMARK_EDGE`] first or last non-empty lines of a page that repeats (digits
//!    replaced, case and spacing ignored) at the edge of more than half of the pages,
//!    at least two, and contains an e-mail address, an order, transaction or invoice
//!    number, or "licensed to" / "prepared for" / "purchased by". Every line of the
//!    document with that key is removed from the stored text, so it is never searched,
//!    shown in a snippet or sent to a model; only the number of removed lines is kept
//!    ([`CleanDoc::watermark_lines`]).
//! 3. **Hyphenation**: a word split by a hyphen at a line end is joined (`grap-␤ple` →
//!    `grapple`) when the next line starts with a lowercase letter, unless the
//!    hyphenated form occurs more often in the same book than the joined one
//!    (`half-␤orc` stays `half-orc` in a book that writes "half-orc" elsewhere).
//! 4. **Running heads and footers** ([`running_keys`]): a line among the [`RUNNING_EDGE`]
//!    first or last non-empty lines of a page that repeats (digits replaced) at the edge
//!    of more than half of the pages — or of more than half of the even or of the odd
//!    pages (at least [`RUNNING_SIDE_MIN`]), since books alternate the book's title and
//!    the chapter's — in a document of at least [`RUNNING_MIN_PAGES`] pages. Such lines
//!    stay in the stored text (they help a reader orient) and are listed in
//!    [`CleanPage::running`]; [`strip_running`] takes them out of the text given to the
//!    search engine and to snippets. Page numbers are running heads by this rule ("12",
//!    "13", … all read `#`).
//! 5. **Quality** ([`quality`]): with at least [`QUALITY_MIN_CHARS`] non-space characters,
//!    a page is poor when more than 5 % of them are private-use or replacement
//!    characters, fewer than 60 % are letters or digits, or fewer than half of its
//!    tokens look like words or numbers. A poor page is stored with `quality = 'poor'`,
//!    flagged `needs_ocr` and searched with [`POOR_WEIGHT`].
//! 6. **Too little text**: fewer than [`NEEDS_OCR_CHARS`] non-space characters →
//!    `needs_ocr` (probably a scan).
//!
//! Reading order is PDFium's (no change). EPUB and plain-text sections
//! ([`clean_section`]) get the Unicode rule, collapsed whitespace and the quality score;
//! the page rules do not apply to them.

use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

/// A page with fewer non-space characters than this is flagged `needs_ocr` (§3).
pub const NEEDS_OCR_CHARS: usize = 100;
/// Non-empty lines at the top and at the bottom of a page that can be running heads.
pub const RUNNING_EDGE: usize = 2;
/// Non-empty lines at the top and at the bottom of a page that can be watermarks.
pub const WATERMARK_EDGE: usize = 3;
/// Documents with fewer pages get no running heads (nothing repeats meaningfully).
pub const RUNNING_MIN_PAGES: usize = 4;
/// A head repeating on one side only (even or odd pages) must be on at least this many
/// pages of that side.
pub const RUNNING_SIDE_MIN: usize = 3;
/// Longest line (characters) that can be a running head or a watermark.
pub const MAX_EDGE_LINE: usize = 200;
/// Pages with fewer non-space characters are not scored (too little to judge).
pub const QUALITY_MIN_CHARS: usize = 50;
/// Search weight of a poor page (1.0 for others): its score is multiplied by this.
pub const POOR_WEIGHT: f64 = 0.25;

/// One page after clean-up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanPage {
    /// The stored text: watermarks removed, running heads kept.
    pub text: String,
    /// Running heads of this page (lines of `text`, trimmed), left out of the search.
    pub running: Vec<String>,
    /// `false` when the text layer looks like garbage.
    pub quality_ok: bool,
    /// Too little text, or a poor text layer: phase 2 OCR queue.
    pub needs_ocr: bool,
}

impl CleanPage {
    /// The text given to the search engine: [`CleanPage::text`] without its running
    /// heads.
    pub fn searchable(&self) -> String {
        strip_running(&self.text, &self.running)
    }
}

/// The cleaned document: its pages and how many watermark lines were removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanDoc {
    pub pages: Vec<CleanPage>,
    pub watermark_lines: u32,
}

/// Unicode clean-up of one piece of text: NFKC, without soft hyphens, zero-width
/// characters and control characters other than `\n` and `\t`; line ends as `\n`.
pub fn normalize(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    text.nfkc()
        .filter(|&c| {
            !matches!(
                c,
                '\u{00AD}' | '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}'
            ) && (!c.is_control() || c == '\n' || c == '\t')
        })
        .collect()
}

/// Clean every page of one document (pages in order, as extracted).
pub fn clean_document(pages: &[String]) -> CleanDoc {
    let mut normalized: Vec<String> = pages.iter().map(|p| normalize(p)).collect();
    // Watermarks first: they are removed before anything else looks at the lines (a
    // hyphen join must never pull one into the text).
    let marks = watermark_keys(&normalized);
    let mut watermark_lines = 0u32;
    if !marks.is_empty() {
        for page in &mut normalized {
            let kept: Vec<&str> = page
                .split('\n')
                .filter(|line| {
                    let gone = line_key(line).is_some_and(|k| marks.contains(&k));
                    watermark_lines += u32::from(gone);
                    !gone
                })
                .collect();
            *page = kept.join("\n");
        }
    }
    let running = running_keys(&normalized);
    let counts = word_counts(&normalized);
    let pages = normalized
        .iter()
        .map(|text| {
            let text = join_hyphenated(text, &counts);
            let heads: Vec<String> = edge_lines(&text, RUNNING_EDGE)
                .into_iter()
                .filter(|line| line_key(line).is_some_and(|k| running.contains(&k)))
                .map(|line| line.trim().to_owned())
                .collect();
            let score = quality(&text);
            let chars = text.chars().filter(|c| !c.is_whitespace()).count();
            CleanPage {
                needs_ocr: chars < NEEDS_OCR_CHARS || !score.ok,
                quality_ok: score.ok,
                running: heads,
                text,
            }
        })
        .collect();
    CleanDoc {
        pages,
        watermark_lines,
    }
}

/// Clean one EPUB or plain-text section (already split at block boundaries, blocks
/// separated by `\n`): Unicode clean-up, whitespace inside each line collapsed, empty
/// lines dropped. Returns the text and whether its quality is ok.
pub fn clean_section(text: &str) -> (String, bool) {
    let text = normalize(text);
    let lines: Vec<String> = text
        .split('\n')
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect();
    let text = lines.join("\n");
    let ok = quality(&text).ok;
    (text, ok)
}

/// The text of a page without its running heads: each of `running` removes one line
/// equal to it (trimmed), looked for among the first, then the last [`RUNNING_EDGE`]
/// non-empty lines. The same function runs when a page is written and when the engine
/// is rebuilt from stored text, so both give the engine the same text.
pub fn strip_running(text: &str, running: &[String]) -> String {
    if running.is_empty() {
        return text.to_owned();
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let filled: Vec<usize> = (0..lines.len())
        .filter(|&i| !lines[i].trim().is_empty())
        .collect();
    let top: Vec<usize> = filled.iter().copied().take(RUNNING_EDGE).collect();
    let bottom: Vec<usize> = filled.iter().rev().copied().take(RUNNING_EDGE).collect();
    let mut drop: HashSet<usize> = HashSet::new();
    for head in running {
        let found = top
            .iter()
            .chain(bottom.iter())
            .copied()
            .find(|&i| !drop.contains(&i) && lines[i].trim() == head);
        if let Some(i) = found {
            drop.insert(i);
        }
    }
    lines
        .iter()
        .enumerate()
        .filter(|(i, _)| !drop.contains(i))
        .map(|(_, l)| *l)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The key a line repeats under: trimmed, whitespace collapsed, lowercase, every run of
/// digits replaced by `#`. `None` for an empty line or one longer than
/// [`MAX_EDGE_LINE`].
fn line_key(line: &str) -> Option<String> {
    let line = line.trim();
    if line.is_empty() || line.chars().count() > MAX_EDGE_LINE {
        return None;
    }
    let mut key = String::with_capacity(line.len());
    let mut last_digit = false;
    let mut last_space = false;
    for c in line.chars() {
        if c.is_numeric() {
            if !last_digit {
                key.push('#');
            }
            last_digit = true;
            last_space = false;
        } else if c.is_whitespace() {
            if !last_space {
                key.push(' ');
            }
            last_space = true;
            last_digit = false;
        } else {
            key.extend(c.to_lowercase());
            last_digit = false;
            last_space = false;
        }
    }
    Some(key)
}

/// The first and last `n` non-empty lines of `text` (each line once).
fn edge_lines(text: &str, n: usize) -> Vec<&str> {
    let filled: Vec<&str> = text.split('\n').filter(|l| !l.trim().is_empty()).collect();
    if filled.len() <= 2 * n {
        return filled;
    }
    let mut out: Vec<&str> = filled[..n].to_vec();
    out.extend_from_slice(&filled[filled.len() - n..]);
    out
}

/// Per key: on how many pages it is an edge line, and on how many even / odd pages.
fn edge_counts(pages: &[String], n: usize) -> HashMap<String, [usize; 3]> {
    let mut counts: HashMap<String, [usize; 3]> = HashMap::new();
    for (i, page) in pages.iter().enumerate() {
        let keys: HashSet<String> = edge_lines(page, n)
            .into_iter()
            .filter_map(line_key)
            .collect();
        for key in keys {
            let c = counts.entry(key).or_default();
            c[0] += 1;
            c[1 + i % 2] += 1;
        }
    }
    counts
}

/// Keys of the running heads and footers of a document (rule 4).
pub fn running_keys(pages: &[String]) -> HashSet<String> {
    let total = pages.len();
    if total < RUNNING_MIN_PAGES {
        return HashSet::new();
    }
    let even = total.div_ceil(2);
    let odd = total / 2;
    edge_counts(pages, RUNNING_EDGE)
        .into_iter()
        .filter(|(_, [all, on_even, on_odd])| {
            *all * 2 > total
                || (*on_even * 2 > even && *on_even >= RUNNING_SIDE_MIN)
                || (*on_odd * 2 > odd && *on_odd >= RUNNING_SIDE_MIN)
        })
        .map(|(key, _)| key)
        .collect()
}

/// Whether a line reads like a storefront watermark: an e-mail address, an order,
/// transaction or invoice number, or "licensed to" / "prepared for" / "purchased by".
pub fn looks_like_watermark(line: &str) -> bool {
    let lower = line.to_lowercase();
    let email = lower.split_whitespace().any(|w| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric());
        match w.split_once('@') {
            Some((user, host)) => {
                !user.is_empty()
                    && host.contains('.')
                    && !host.starts_with('.')
                    && !host.ends_with('.')
            }
            None => false,
        }
    });
    if email {
        return true;
    }
    if ["licensed to", "prepared for", "purchased by"]
        .iter()
        .any(|p| lower.contains(p))
    {
        return true;
    }
    let numbered = ["order", "transaction", "invoice"].iter().any(|w| {
        lower.match_indices(w).any(|(at, _)| {
            let after: String = lower[at + w.len()..].chars().take(16).collect();
            let digits = after
                .chars()
                .skip_while(|c| !c.is_ascii_digit())
                .take_while(char::is_ascii_digit)
                .count();
            digits >= 4 || after.trim_start().starts_with('#')
        })
    });
    numbered
}

/// Keys of the storefront watermark lines of a document (rule 2).
pub fn watermark_keys(pages: &[String]) -> HashSet<String> {
    let total = pages.len();
    if total < 2 {
        return HashSet::new();
    }
    // The key alone loses the line's text (digits): keep one original per key.
    let mut originals: HashMap<String, &str> = HashMap::new();
    for page in pages {
        for line in edge_lines(page, WATERMARK_EDGE) {
            if let Some(key) = line_key(line) {
                originals.entry(key).or_insert(line);
            }
        }
    }
    edge_counts(pages, WATERMARK_EDGE)
        .into_iter()
        .filter(|(key, [all, _, _])| {
            *all >= 2
                && *all * 2 > total
                && originals.get(key).is_some_and(|l| looks_like_watermark(l))
        })
        .map(|(key, _)| key)
        .collect()
}

/// The quality score of one page or section (rule 5).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quality {
    /// Non-space characters.
    pub chars: usize,
    /// Share of letters and digits among them.
    pub alnum: f64,
    /// Share of private-use and replacement characters among them.
    pub bad: f64,
    /// Share of tokens that look like words or numbers.
    pub words: f64,
    /// Good enough to search at full weight.
    pub ok: bool,
}

fn is_private_use(c: char) -> bool {
    matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD) || c == '\u{FFFD}'
}

/// Whether a token (split at whitespace) looks like a word or a number. Punctuation
/// around it is ignored; a token of only punctuation of one or two characters (a
/// bullet, a dash) is `None` (not counted).
fn word_like(token: &str) -> Option<bool> {
    let core = token.trim_matches(|c: char| !c.is_alphanumeric());
    if core.is_empty() {
        return if token.chars().count() <= 2 {
            None
        } else {
            Some(false)
        };
    }
    let n = core.chars().count();
    if n > 30 {
        return Some(false);
    }
    let inner = |c: char| matches!(c, '\'' | '’' | '-' | '.' | '‐');
    let number = core
        .chars()
        .all(|c| c.is_numeric() || matches!(c, '.' | ',' | ':' | '/' | '%' | '-' | '+' | '×'));
    if number {
        return Some(true);
    }
    // Letters with inner apostrophes, hyphens or dots; digits allowed at the end
    // ("d20", "3rd", "5e").
    if !core.chars().all(|c| c.is_alphanumeric() || inner(c)) {
        return Some(false);
    }
    if core.chars().any(is_private_use) {
        return Some(false);
    }
    // Case: "word", "Word", "WORD" (and "McDonald"-like once); not "wOrD".
    let letters: Vec<char> = core.chars().filter(|c| c.is_alphabetic()).collect();
    let flips = letters
        .windows(2)
        .filter(|w| w[0].is_lowercase() && w[1].is_uppercase())
        .count();
    if flips > 1 {
        return Some(false);
    }
    // An all-lowercase Latin word of four or more letters has a vowel.
    let ascii_lower = letters.iter().all(|c| c.is_ascii_lowercase());
    let voweless =
        ascii_lower && letters.len() >= 4 && !letters.iter().any(|c| "aeiouy".contains(*c));
    Some(!voweless)
}

/// Score one page or section (rule 5).
pub fn quality(text: &str) -> Quality {
    let mut chars = 0usize;
    let mut alnum = 0usize;
    let mut bad = 0usize;
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        chars += 1;
        if c.is_alphanumeric() && !is_private_use(c) {
            alnum += 1;
        }
        if is_private_use(c) {
            bad += 1;
        }
    }
    let (mut tokens, mut words) = (0usize, 0usize);
    for token in text.split_whitespace() {
        if let Some(w) = word_like(token) {
            tokens += 1;
            words += usize::from(w);
        }
    }
    let share = |n: usize, of: usize| if of == 0 { 1.0 } else { n as f64 / of as f64 };
    let mut q = Quality {
        chars,
        alnum: share(alnum, chars),
        bad: share(bad, chars),
        words: share(words, tokens),
        ok: true,
    };
    if chars >= QUALITY_MIN_CHARS {
        q.ok = q.bad <= 0.05 && q.alnum >= 0.6 && q.words >= 0.5;
    }
    q
}

fn is_hyphen(c: char) -> bool {
    c == '-' || c == '\u{2010}'
}

/// Lowercased words of the book, hyphenated compounds (`half-orc`) counted as one word,
/// with how often each occurs.
fn word_counts(pages: &[String]) -> HashMap<String, u32> {
    let mut counts = HashMap::new();
    for page in pages {
        let mut word = String::new();
        let mut chars = page.chars().peekable();
        while let Some(c) = chars.next() {
            let inner_hyphen = is_hyphen(c)
                && !word.is_empty()
                && chars.peek().is_some_and(|n| n.is_alphanumeric());
            if c.is_alphanumeric() {
                word.extend(c.to_lowercase());
            } else if inner_hyphen {
                word.push('-');
            } else if !word.is_empty() {
                *counts.entry(std::mem::take(&mut word)).or_insert(0) += 1;
            }
        }
        if !word.is_empty() {
            *counts.entry(word).or_insert(0) += 1;
        }
    }
    counts
}

/// Join words split by a hyphen at a line end: the line ends in `<letter>-` and the
/// next line starts with a lowercase letter. The fragment moves up to the first line.
fn join_hyphenated(text: &str, counts: &HashMap<String, u32>) -> String {
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    let mut i = 0;
    while i + 1 < lines.len() {
        let line = lines[i].trim_end();
        let mut rev = line.chars().rev();
        let split = matches!(
            (rev.next(), rev.next()),
            (Some(h), Some(l)) if is_hyphen(h) && l.is_alphabetic()
        );
        let next = lines[i + 1].trim_start();
        if !split || !next.chars().next().is_some_and(char::is_lowercase) {
            i += 1;
            continue;
        }
        let head = &line[..line.len() - line.chars().last().map_or(0, char::len_utf8)];
        let left: String = head
            .chars()
            .rev()
            .take_while(|c| c.is_alphanumeric())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let right_len: usize = next
            .chars()
            .take_while(|c| c.is_alphanumeric())
            .map(char::len_utf8)
            .sum();
        let right = &next[..right_len];
        let lower = |s: &str| s.to_lowercase();
        let joined = lower(&format!("{left}{right}"));
        let hyphenated = lower(&format!("{left}-{right}"));
        let keep = counts.get(&hyphenated).copied().unwrap_or(0)
            > counts.get(&joined).copied().unwrap_or(0);
        let merged = if keep {
            format!("{head}-{right}")
        } else {
            format!("{head}{right}")
        };
        let rest = next[right_len..].trim_start().to_owned();
        lines[i] = merged;
        lines[i + 1] = rest;
        i += 1;
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three lines of prose that differ from page to page (as real pages do).
    fn body(n: usize) -> String {
        const S: [&str; 12] = [
            "The party travels north along the river.",
            "They meet a merchant who sells rope and torches.",
            "The road is long and the weather turns cold.",
            "A wolf howls somewhere beyond the hills.",
            "At the inn the keeper tells of a missing child.",
            "Rain falls on the old stone bridge all night.",
            "The wizard studies a map by candlelight.",
            "Bandits watch the caravan from the trees.",
            "A bell rings twice in the empty chapel.",
            "The dwarf counts the coins a second time.",
            "Smoke rises from the chimneys of the village.",
            "Nobody remembers who built the tower.",
        ];
        format!(
            "{}
{}
{}",
            S[n % 12],
            S[(n + 4) % 12],
            S[(n + 8) % 12]
        )
    }

    #[test]
    fn unicode_clean_up() {
        assert_eq!(normalize("ﬁre\u{00AD}ball\u{200B}"), "fireball");
        assert_eq!(normalize("ＡＢＣ"), "ABC");
        assert_eq!(normalize("a\r\nb\rc\u{0007}d\te"), "a\nb\ncd\te");
        assert_eq!(normalize("ﬂame and ﬀ"), "flame and ff");
    }

    #[test]
    fn line_end_hyphens_join_unless_the_book_prefers_the_hyphen() {
        let doc = clean_document(&[
            "You can grap-\nple a creature.\nA half-\norc fighter.".to_owned(),
            "The half-orc and another half-orc.".to_owned(),
        ]);
        assert_eq!(
            doc.pages[0].text,
            "You can grapple\na creature.\nA half-orc\nfighter."
        );
        // A capital after the break is not a split word; neither is a lone hyphen.
        let doc = clean_document(&["Chapter One -\nThe End\nwell-\n- item".to_owned()]);
        assert_eq!(doc.pages[0].text, "Chapter One -\nThe End\nwell-\n- item");
        // Counts are per book: in a book that writes "halforc", the split one joins.
        let doc = clean_document(&["A half-\norc.".to_owned(), "One halforc.".to_owned()]);
        assert_eq!(doc.pages[0].text, "A halforc\n.");
    }

    #[test]
    fn short_pages_need_ocr() {
        let doc = clean_document(&["   ".to_owned(), "word ".repeat(40)]);
        assert!(doc.pages[0].needs_ocr);
        assert!(!doc.pages[1].needs_ocr);
        assert_eq!(doc.watermark_lines, 0);
    }

    #[test]
    fn running_heads_stay_stored_but_are_not_searched() {
        let pages: Vec<String> = (0..6)
            .map(|n| format!("Player's Handbook\n{}\n{}", body(n), 10 + n))
            .collect();
        let doc = clean_document(&pages);
        for (n, page) in doc.pages.iter().enumerate() {
            assert!(page.text.starts_with("Player's Handbook\n"), "{n}");
            assert_eq!(
                page.running,
                vec!["Player's Handbook".to_owned(), (10 + n).to_string()]
            );
            let searchable = page.searchable();
            assert!(!searchable.contains("Handbook"), "{searchable}");
            assert!(!searchable.contains(&(10 + n).to_string()));
            assert!(searchable.contains(body(n).lines().next().unwrap()));
        }
    }

    #[test]
    fn alternating_running_heads_count_per_side() {
        // Even pages carry the book's title, odd pages the chapter's.
        let pages: Vec<String> = (0..8)
            .map(|n| {
                let head = if n % 2 == 0 {
                    "Monster Manual"
                } else {
                    "Chapter 3: Dragons"
                };
                format!("{head}\n{}", body(n))
            })
            .collect();
        let doc = clean_document(&pages);
        assert_eq!(doc.pages[0].running, vec!["Monster Manual".to_owned()]);
        assert_eq!(doc.pages[1].running, vec!["Chapter 3: Dragons".to_owned()]);
    }

    #[test]
    fn repeated_lines_away_from_the_edges_are_not_running_heads() {
        // "Hit Points" is in the middle of every page: it stays searchable.
        let pages: Vec<String> = (0..6)
            .map(|n| format!("Goblin {n}\nArmor Class 15\nHit Points\n7 (2d6)\nSpeed 30 ft.\nA small creature number {n}."))
            .collect();
        let doc = clean_document(&pages);
        for page in &doc.pages {
            assert!(
                page.searchable().contains("Hit Points"),
                "{:?}",
                page.running
            );
        }
        // Too few pages: nothing is a running head.
        let doc = clean_document(&[
            "Title\nOne".to_owned(),
            "Title\nTwo".to_owned(),
            "Title\nThree".to_owned(),
        ]);
        assert!(doc.pages.iter().all(|p| p.running.is_empty()));
        // A head on fewer than half the pages is not one.
        let pages: Vec<String> = (0..6)
            .map(|n| {
                if n < 2 {
                    format!("Sidebar\n{}", body(n))
                } else {
                    body(n)
                }
            })
            .collect();
        assert!(clean_document(&pages)
            .pages
            .iter()
            .all(|p| p.running.is_empty()));
    }

    #[test]
    fn storefront_watermarks_are_removed_and_counted() {
        let pages: Vec<String> = (0..5)
            .map(|n| format!("{}\nJane Doe (order #4417215)\n{}", body(n), n + 1))
            .collect();
        let doc = clean_document(&pages);
        assert_eq!(doc.watermark_lines, 5);
        for page in &doc.pages {
            assert!(!page.text.contains("Jane"), "{}", page.text);
            assert!(!page.text.contains("4417215"));
        }
        // E-mail and "licensed to" forms, at the top.
        for mark in [
            "jane.doe@example.com",
            "Licensed to Jane Doe",
            "Prepared for Jane Doe",
        ] {
            let pages: Vec<String> = (0..4).map(|n| format!("{mark}\n{}", body(n))).collect();
            let doc = clean_document(&pages);
            assert_eq!(doc.watermark_lines, 4, "{mark}");
            assert!(doc
                .pages
                .iter()
                .all(|p| !p.text.contains("Jane") && !p.text.contains("jane")));
        }
    }

    #[test]
    fn lines_that_only_look_like_watermarks_stay() {
        // Repeated, at the edge, but nothing personal: a running head, kept.
        let pages: Vec<String> = (0..4)
            .map(|n| format!("Dungeon Master's Guide\n{}", body(n)))
            .collect();
        let doc = clean_document(&pages);
        assert_eq!(doc.watermark_lines, 0);
        assert!(doc
            .pages
            .iter()
            .all(|p| p.text.contains("Dungeon Master's Guide")));
        // An e-mail address on one page only (the publisher's contact): kept.
        let mut pages: Vec<String> = (0..4).map(body).collect();
        pages[3] = format!("{}\nWrite to us at rules@example.com", pages[3]);
        let doc = clean_document(&pages);
        assert_eq!(doc.watermark_lines, 0);
        assert!(doc.pages[3].text.contains("rules@example.com"));
        // "order" in prose is not an order number.
        assert!(!looks_like_watermark("In order to grapple, roll"));
        assert!(looks_like_watermark("Transaction 99887766"));
        assert!(looks_like_watermark("Invoice #A1B2"));
        assert!(!looks_like_watermark("Contact: @handle"));
    }

    #[test]
    fn garbage_text_layers_are_poor() {
        let good = body(1).repeat(3);
        assert!(quality(&good).ok, "{:?}", quality(&good));
        // Broken font encodings: private-use characters.
        let pua: String = "\u{E001}\u{E002}\u{E003} ".repeat(30);
        assert!(!quality(&pua).ok);
        // Symbol soup.
        let soup = "!\"#$ %&'( )*+, -./: ;<=> ?@[\\ ]^_` {|}~ ".repeat(10);
        assert!(!quality(&soup).ok);
        // Letters, but nothing like words.
        let junk = "xKqZ wPlRmT zZqQ vBnMkL qwrtp sdfgh zxcvb ".repeat(10);
        assert!(!quality(&junk).ok, "{:?}", quality(&junk));
        // Tables of numbers are fine.
        let table =
            "Level 1 2 3 4 5\nXP 300 900 2,700 6,500 14,000\nBonus +2 +2 +2 +3 +3\n".repeat(4);
        assert!(quality(&table).ok, "{:?}", quality(&table));
        // Short text is not judged.
        assert!(quality("\u{E001}").ok);
        // A poor page needs OCR.
        let doc = clean_document(&[pua]);
        assert!(!doc.pages[0].quality_ok && doc.pages[0].needs_ocr);
    }

    #[test]
    fn strip_running_takes_edge_lines_only() {
        let text = "Head\nbody Head line\nHead\nmore\n12";
        let out = strip_running(text, &["Head".to_owned(), "12".to_owned()]);
        assert_eq!(out, "body Head line\nHead\nmore");
        assert_eq!(strip_running("a\nb", &[]), "a\nb");
    }

    #[test]
    fn sections_are_collapsed() {
        let (text, ok) = clean_section("  The  ﬁrst\tline \n\n  second   line ");
        assert_eq!(text, "The first line\nsecond line");
        assert!(ok);
    }
}
