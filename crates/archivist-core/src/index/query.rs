//! The query language of "search inside books" (`docs/indexing.md` §2.2, §6.2) and
//! Archivist's own query tree. User text is parsed here into a [`Query`]; each search
//! engine compiles the tree into its own syntax (FTS5: `index::fts`), so user text is
//! never handed to an engine's parser.
//!
//! Syntax, kept simple:
//! - words: all must appear on the same page (`grapple check`), with forgiving endings
//!   ("grappling" finds "grapple");
//! - `"exact phrase"`: those words in that order, exactly as written (a single quoted
//!   word is an exact word, no stemming);
//! - `-word`, `-"phrase"`: pages containing it are left out;
//! - `OR` (in capitals) between two terms: either one (`dragon OR wyrm lair`).
//!
//! Anything else is text: punctuation separates words (`half-orc` is the phrase
//! `"half orc"`, as the index splits it), a lowercase `or` is a word.

use super::clean;
use std::fmt;

/// One searchable term, already normalized into index tokens ([`tokens`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Term {
    /// One word, matched with forgiving endings (stemmed).
    Word(String),
    /// Words in this order, matched exactly (a quoted single word is a phrase of one).
    Phrase(Vec<String>),
}

impl Term {
    /// The term's tokens.
    pub fn tokens(&self) -> &[String] {
        match self {
            Term::Word(w) => std::slice::from_ref(w),
            Term::Phrase(words) => words,
        }
    }
}

impl fmt::Display for Term {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Term::Word(w) => f.write_str(w),
            Term::Phrase(words) => write!(f, "\"{}\"", words.join(" ")),
        }
    }
}

/// A parsed query: every term of `all`, at least one term of each group in `any`, and
/// none of `none`, on the same page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub all: Vec<Term>,
    pub any: Vec<Vec<Term>>,
    pub none: Vec<Term>,
}

impl Query {
    /// No term a page must contain (an empty query, or only exclusions): nothing to
    /// search for.
    pub fn is_empty(&self) -> bool {
        self.all.is_empty() && self.any.is_empty()
    }

    /// Every term a page must (or may) contain, for snippets and highlights.
    pub fn positive_terms(&self) -> impl Iterator<Item = &Term> {
        self.all.iter().chain(self.any.iter().flatten())
    }

    /// The same query with `from` replaced by `to` wherever it is a positive word
    /// (typo fallback).
    pub fn replace_word(&self, from: &str, to: &str) -> Query {
        let swap = |t: &Term| match t {
            Term::Word(w) if w == from => Term::Word(to.to_owned()),
            other => other.clone(),
        };
        Query {
            all: self.all.iter().map(swap).collect(),
            any: self
                .any
                .iter()
                .map(|g| g.iter().map(swap).collect())
                .collect(),
            none: self.none.clone(),
        }
    }
}

impl fmt::Display for Query {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts: Vec<String> = self.all.iter().map(Term::to_string).collect();
        for group in &self.any {
            let alts: Vec<String> = group.iter().map(Term::to_string).collect();
            parts.push(alts.join(" OR "));
        }
        parts.extend(self.none.iter().map(|t| format!("-{t}")));
        f.write_str(&parts.join(" "))
    }
}

/// Index tokens of `text`: normalized like stored text ([`clean::normalize`]: NFKC),
/// lowercased, diacritics removed, split at everything that is not a letter or a digit
/// (what FTS5's `unicode61 remove_diacritics 2` tokenizer does).
pub fn tokens(text: &str) -> Vec<String> {
    let folded = fold(&clean::normalize(text));
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Lowercase and remove diacritics (NFD, combining marks dropped).
pub(crate) fn fold(text: &str) -> String {
    use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
    text.nfd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect()
}

/// A lexeme of the user's text.
enum Lex {
    Or,
    Term {
        negated: bool,
        quoted: bool,
        text: String,
    },
}

fn lex(text: &str) -> Vec<Lex> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let mut negated = false;
        if c == '-' {
            chars.next();
            match chars.peek() {
                Some(n) if !n.is_whitespace() => negated = true,
                _ => continue,
            }
        }
        if chars.peek() == Some(&'"') {
            chars.next();
            let mut phrase = String::new();
            for c in chars.by_ref() {
                if c == '"' {
                    break;
                }
                phrase.push(c);
            }
            out.push(Lex::Term {
                negated,
                quoted: true,
                text: phrase,
            });
            continue;
        }
        let mut word = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() || c == '"' {
                break;
            }
            word.push(c);
            chars.next();
        }
        if word == "OR" && !negated {
            out.push(Lex::Or);
        } else {
            out.push(Lex::Term {
                negated,
                quoted: false,
                text: word,
            });
        }
    }
    out
}

fn term(text: &str, quoted: bool) -> Option<Term> {
    let mut toks = tokens(text);
    match toks.len() {
        0 => None,
        1 if !quoted => toks.pop().map(Term::Word),
        _ => Some(Term::Phrase(toks)),
    }
}

/// Parse the user's text (see the module documentation). Never fails: what is not
/// syntax is text, and terms without letters or digits are dropped.
pub fn parse(text: &str) -> Query {
    let mut groups: Vec<Vec<Term>> = Vec::new();
    let mut none: Vec<Term> = Vec::new();
    // An `OR` right after a positive term joins the next positive term to its group.
    let mut join_next = false;
    let mut last_positive = false;
    for lex in lex(text) {
        match lex {
            Lex::Or => join_next = last_positive,
            Lex::Term {
                negated,
                quoted,
                text,
            } => {
                let Some(t) = term(&text, quoted) else {
                    continue;
                };
                if negated {
                    if !none.contains(&t) {
                        none.push(t);
                    }
                    join_next = false;
                    last_positive = false;
                    continue;
                }
                match groups.last_mut() {
                    Some(group) if join_next => {
                        if !group.contains(&t) {
                            group.push(t);
                        }
                    }
                    _ => groups.push(vec![t]),
                }
                join_next = false;
                last_positive = true;
            }
        }
    }
    let mut query = Query {
        none,
        ..Query::default()
    };
    for group in groups {
        if group.len() == 1 {
            let t = group.into_iter().next().expect("one term");
            if !query.all.contains(&t) {
                query.all.push(t);
            }
        } else if !query.any.contains(&group) {
            query.any.push(group);
        }
    }
    query
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Term {
        Term::Word(s.into())
    }

    fn p(s: &[&str]) -> Term {
        Term::Phrase(s.iter().map(|s| (*s).to_owned()).collect())
    }

    #[test]
    fn words_phrases_exclusions_and_alternatives() {
        let q = parse(r#"Grapple "ice dragon" -lair -"red wyrm" fire OR frost"#);
        assert_eq!(q.all, vec![w("grapple"), p(&["ice", "dragon"])]);
        assert_eq!(q.any, vec![vec![w("fire"), w("frost")]]);
        assert_eq!(q.none, vec![w("lair"), p(&["red", "wyrm"])]);
        assert!(!q.is_empty());
    }

    #[test]
    fn punctuation_splits_words_into_phrases() {
        assert_eq!(parse("half-orc").all, vec![p(&["half", "orc"])]);
        assert_eq!(parse("\"grapple\"").all, vec![p(&["grapple"])]);
        assert_eq!(parse("FIreball Élan").all, vec![w("fireball"), w("elan")]);
    }

    #[test]
    fn syntax_characters_never_reach_an_engine() {
        // FTS5 operators and quotes are just text (dropped where they are not letters).
        let q = parse(r#"NEAR(a b) * ^col: AND NOT "unterminated"#);
        assert_eq!(
            q.all,
            vec![
                p(&["near", "a"]),
                w("b"),
                w("col"),
                w("and"),
                w("not"),
                p(&["unterminated"])
            ]
        );
        assert!(parse("- -- \"\" OR").is_empty());
        let only_not = parse("-dragon");
        assert!(only_not.is_empty());
        assert_eq!(only_not.none, vec![w("dragon")]);
    }

    #[test]
    fn or_needs_terms_on_both_sides() {
        let q = parse("OR a OR OR b or c OR");
        assert_eq!(q.any, vec![vec![w("a"), w("b")]]);
        assert_eq!(q.all, vec![w("or"), w("c")]);
        let q = parse("a OR -b c");
        assert_eq!(q.all, vec![w("a"), w("c")]);
        assert_eq!(q.none, vec![w("b")]);
    }

    #[test]
    fn display_round_trips() {
        let q = parse(r#"a "b c" x OR y -z"#);
        assert_eq!(parse(&q.to_string()), q);
    }
}
