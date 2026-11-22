//! Text clean-up at extraction (`docs/indexing.md` §3.1). The cleaned text is what is
//! stored, searched, shown in snippets and later sent to a model, so search and
//! snippets always agree.
//!
//! Phase 1a does the rules that need no statistics beyond the book itself:
//! - NFKC (ligatures `ﬁ` → `fi`, full-width forms), which FTS5's tokenizer does not fold;
//! - soft hyphens and zero-width characters removed;
//! - control characters other than newline and tab removed, `\r\n` / `\r` → `\n`;
//! - a word split by a hyphen at a line end is joined (`grap-␤ple` → `grapple`), unless
//!   the hyphenated form occurs more often in the same book than the joined one
//!   (`half-␤orc` stays `half-orc` in a book that writes "half-orc" elsewhere).
//!
//! Running heads, the per-page quality score and storefront watermark removal are
//! phase 1b: they belong in [`phase_1b_rules`], which runs on the whole document after
//! the rules above and is a no-op today.

use std::collections::HashMap;
use unicode_normalization::UnicodeNormalization;

/// A page with fewer non-space characters than this is flagged `needs_ocr` (§3).
pub const NEEDS_OCR_CHARS: usize = 100;

/// One page after clean-up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanPage {
    pub text: String,
    /// Running heads taken out of the searchable text (phase 1b; always `None` now).
    pub running: Option<String>,
    /// `false` when the text layer looks like garbage (phase 1b; always `true` now).
    pub quality_ok: bool,
    /// Too little text: probably a scan (phase 2 OCR queue).
    pub needs_ocr: bool,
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
    let normalized: Vec<String> = pages.iter().map(|p| normalize(p)).collect();
    let counts = word_counts(&normalized);
    let mut doc = CleanDoc {
        pages: normalized
            .iter()
            .map(|text| {
                let text = join_hyphenated(text, &counts);
                let letters = text.chars().filter(|c| !c.is_whitespace()).count();
                CleanPage {
                    needs_ocr: letters < NEEDS_OCR_CHARS,
                    text,
                    running: None,
                    quality_ok: true,
                }
            })
            .collect(),
        watermark_lines: 0,
    };
    doc.watermark_lines = phase_1b_rules(&mut doc.pages);
    doc
}

/// The place for the document-level rules of phase 1b (§3.1), run after the rules of
/// phase 1a on the whole document; returns the number of watermark lines removed:
/// - **running heads**: lines repeating (digits replaced) at the top or bottom of more
///   than half the pages move from `text` to `running` (kept for display, not searched);
/// - **quality**: a per-page score (letters among non-space characters, private-use and
///   U+FFFD share, word-like tokens) sets `quality_ok = false` and `needs_ocr`;
/// - **storefront watermarks**: an edge line on most pages with an e-mail address, an
///   order number or "licensed to" is removed from `text` entirely and counted.
///
/// Not built in phase 1a: a no-op.
pub fn phase_1b_rules(_pages: &mut [CleanPage]) -> u32 {
    0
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
        // The rest may itself end in a split word: look at this line pair again only
        // if the next line still has content.
        i += 1;
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_clean_up() {
        assert_eq!(normalize("ﬁre\u{00AD}ball\u{200B}"), "fireball");
        assert_eq!(normalize("ＡＢＣ"), "ABC");
        assert_eq!(normalize("a\r\nb\rc\u{0007}d\te"), "a\nb\ncd\te");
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
    }

    #[test]
    fn short_pages_need_ocr() {
        let doc = clean_document(&["   ".to_owned(), "x".repeat(200)]);
        assert!(doc.pages[0].needs_ocr);
        assert!(!doc.pages[1].needs_ocr);
        assert_eq!(doc.watermark_lines, 0);
    }
}
