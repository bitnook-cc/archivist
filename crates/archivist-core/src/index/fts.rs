//! The SQLite FTS5 search engine (`docs/indexing.md` §10 Q7; measured in
//! `tools/index-bench`, see its `RESULTS.md`).
//!
//! Two **contentless** FTS5 tables in the text store's database (FTS5 has one tokenizer
//! per table), so the page text is stored once, compressed, in `units`:
//! - `fts_exact`: `unicode61 remove_diacritics 2` — exact words and phrases;
//! - `fts_stem`: `porter unicode61 remove_diacritics 2` — English stemming ("grappling"
//!   finds "grapple"). Only English is stemmed for now (owner, Q7); books in other
//!   languages still match exactly through `fts_exact`.
//!
//! Both use `contentless_delete=1`, so a document's rows can be deleted. A row id is
//! `doc << 20 | n` (the `docs` row of the generation, the unit number), which lets a
//! hash filter and a delete work on ranges, and never collides across generations
//! (`docs.id` is `AUTOINCREMENT`). Search hits are mapped back to `(hash, gen, n)` in the
//! same read transaction, so a hit can never show another generation's text.
//!
//! Each table has two columns, the unit's searchable text and its outline heading; a
//! word may match either, and BM25 weighs the heading [`HEADING_WEIGHT`] times the text.
//! A unit with a weight other than 1 (a poor text layer, §3.1) has a row in
//! `fts_weight`, which multiplies its score.
//!
//! Ranking: BM25 on the stemmed table, plus 1.5 × BM25 of the exact table when the
//! page matches the query exactly too. Both tables are matched in full and joined on
//! the row id: restricting one side to the other's rows makes FTS5 re-run the match
//! per row (seconds per query), and a per-word exact bonus (an OR query on the exact
//! side) costs about three times the time (RESULTS.md, "How the FTS5 combined query is
//! written matters a lot"). Phrases are checked on `fts_exact`.
//!
//! Typo fallback: a vocabulary (`fts_vocab`, from `fts5vocab` over `fts_exact`) with a
//! trigram index (`fts_vocab_tri`); a word that matches nothing anywhere is replaced by
//! the most frequent vocabulary term at edit distance 1. The vocabulary is rebuilt by
//! [`SearchEngine::maintain`] after the worker changed documents (a stale vocabulary
//! only means a missing suggestion: suggestions are checked by searching).

use super::{
    engine::{Correction, EngineResults, SearchEngine, StoredDoc, UnitHit, UnitText, UnitsKey},
    query::{Query, Term},
};
use crate::{ContentHash, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;

/// Bits of a row id that hold the unit number.
pub const UNIT_BITS: u32 = 20;
/// Most units a document can have in the index (pages beyond are not indexed).
pub const MAX_UNITS: u32 = 1 << UNIT_BITS;
/// Weight of the exact table's BM25 added to the stemmed one's.
pub const EXACT_BOOST: f64 = 1.5;
/// BM25 column weight of the heading (the text's is 1).
pub const HEADING_WEIGHT: f64 = 2.0;
/// Below this many units in the index every vocabulary term is kept; above it only
/// terms on at least two units (cuts OCR noise, RESULTS.md).
const SMALL_INDEX_UNITS: i64 = 1000;

const SCHEMA: &str = "
CREATE VIRTUAL TABLE IF NOT EXISTS fts_exact USING fts5(body, heading,
  tokenize = 'unicode61 remove_diacritics 2', content = '', contentless_delete = 1);
CREATE VIRTUAL TABLE IF NOT EXISTS fts_stem USING fts5(body, heading,
  tokenize = 'porter unicode61 remove_diacritics 2', content = '', contentless_delete = 1);
CREATE TABLE IF NOT EXISTS fts_weight (id INTEGER PRIMARY KEY, w REAL NOT NULL);
CREATE TABLE IF NOT EXISTS fts_vocab (
  id INTEGER PRIMARY KEY, term TEXT NOT NULL UNIQUE, doc INTEGER NOT NULL);
CREATE VIRTUAL TABLE IF NOT EXISTS fts_vocab_tri USING fts5(term, tokenize = 'trigram',
  content = 'fts_vocab', content_rowid = 'id', detail = 'none');
";

/// The FTS5 engine. Stateless: everything lives in the store's database.
#[derive(Debug, Clone, Copy, Default)]
pub struct Fts5Engine;

fn row_id(doc: i64, n: u32) -> i64 {
    (doc << UNIT_BITS) | i64::from(n)
}

/// An FTS5 string: the term's tokens in double quotes (a phrase when there are
/// several), quotes doubled. Tokens are letters and digits only ([`super::query`]),
/// so nothing in them is FTS5 syntax; quoting is the second line of defence.
fn quoted(term: &Term) -> String {
    format!("\"{}\"", term.tokens().join(" ").replace('"', "\"\""))
}

fn and(parts: &[String]) -> Option<String> {
    match parts.len() {
        0 => None,
        1 => Some(parts[0].clone()),
        _ => Some(format!("({})", parts.join(" AND "))),
    }
}

fn or(parts: &[String]) -> Option<String> {
    match parts.len() {
        0 => None,
        1 => Some(parts[0].clone()),
        _ => Some(format!("({})", parts.join(" OR "))),
    }
}

/// The MATCH expressions one query compiles to.
#[derive(Debug, PartialEq, Eq)]
struct Compiled {
    /// On `fts_stem`: every positive term (phrases as stemmed phrases, a superset of
    /// the exact ones), alternatives, minus excluded words. Defines the candidates.
    stem: String,
    /// On `fts_exact`: the positive terms exactly, for the ranking bonus.
    exact: String,
    /// On `fts_exact`: the positive phrases (outside alternatives), required.
    phrases: Option<String>,
    /// On `fts_exact`: excluded phrases.
    excluded_phrases: Option<String>,
}

fn compile(query: &Query) -> Option<Compiled> {
    if query.is_empty() {
        return None;
    }
    let mut positive: Vec<String> = query.all.iter().map(quoted).collect();
    positive.extend(
        query
            .any
            .iter()
            .filter_map(|g| or(&g.iter().map(quoted).collect::<Vec<_>>())),
    );
    let positive = and(&positive)?;
    let excluded_words: Vec<String> = query
        .none
        .iter()
        .filter(|t| matches!(t, Term::Word(_)))
        .map(quoted)
        .collect();
    let stem = match or(&excluded_words) {
        Some(not) => format!("{positive} NOT {not}"),
        None => positive.clone(),
    };
    let phrases: Vec<String> = query
        .all
        .iter()
        .filter(|t| matches!(t, Term::Phrase(_)))
        .map(quoted)
        .collect();
    let excluded_phrases: Vec<String> = query
        .none
        .iter()
        .filter(|t| matches!(t, Term::Phrase(_)))
        .map(quoted)
        .collect();
    Some(Compiled {
        stem,
        exact: positive,
        phrases: and(&phrases),
        excluded_phrases: or(&excluded_phrases),
    })
}

impl Fts5Engine {
    /// Fill `temp.search_filter` with the `docs` ids of `hashes`.
    fn set_filter(conn: &Connection, hashes: &[ContentHash]) -> Result<()> {
        conn.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS search_filter (id INTEGER PRIMARY KEY);
             DELETE FROM temp.search_filter;",
        )?;
        let mut ins = conn.prepare_cached(
            "INSERT OR IGNORE INTO temp.search_filter (id) SELECT id FROM docs WHERE hash = ?1",
        )?;
        for hash in hashes {
            ins.execute([hash])?;
        }
        Ok(())
    }

    /// Whether `word` matches any unit at all (stemmed).
    fn found(conn: &Connection, word: &str) -> Result<bool> {
        let q = quoted(&Term::Word(word.to_owned()));
        Ok(conn
            .prepare_cached("SELECT 1 FROM fts_stem WHERE fts_stem MATCH ?1 LIMIT 1")?
            .query_row([q], |_| Ok(()))
            .optional()?
            .is_some())
    }

    /// The most frequent vocabulary term at edit distance 1 from `word`.
    fn suggestion(conn: &Connection, word: &str) -> Result<Option<String>> {
        let chars: Vec<char> = word.chars().collect();
        if chars.len() < 3 {
            return Ok(None);
        }
        let trigrams: Vec<String> = chars
            .windows(3)
            .map(|t| format!("\"{}\"", t.iter().collect::<String>().replace('"', "\"\"")))
            .collect();
        let mut stmt = conn.prepare_cached(
            "SELECT v.term, v.doc FROM fts_vocab_tri JOIN fts_vocab v ON v.id = fts_vocab_tri.rowid
             WHERE fts_vocab_tri MATCH ?1 AND length(v.term) BETWEEN ?2 AND ?3",
        )?;
        let mut rows = stmt.query(params![
            trigrams.join(" OR "),
            chars.len() as i64 - 1,
            chars.len() as i64 + 1
        ])?;
        let mut best: Option<(String, i64)> = None;
        while let Some(r) = rows.next()? {
            let term: String = r.get(0)?;
            if term != word && strsim::osa_distance(&term, word) == 1 {
                let doc: i64 = r.get(1)?;
                if best
                    .as_ref()
                    .is_none_or(|(t, d)| doc > *d || (doc == *d && term < *t))
                {
                    best = Some((term, doc));
                }
            }
        }
        Ok(best.map(|(t, _)| t))
    }

    fn run(
        conn: &Connection,
        compiled: &Compiled,
        filtered: bool,
        limit: usize,
    ) -> Result<Vec<(i64, f64)>> {
        let f = if filtered {
            format!("AND (rowid >> {UNIT_BITS}) IN (SELECT id FROM temp.search_filter)")
        } else {
            String::new()
        };
        let mut args: Vec<String> = vec![compiled.stem.clone(), compiled.exact.clone()];
        let mut ctes = vec![
            format!(
                "s AS MATERIALIZED (SELECT rowid AS id, bm25(fts_stem, 1.0, {HEADING_WEIGHT}) AS r FROM fts_stem
                   WHERE fts_stem MATCH ?1 {f})"
            ),
            format!(
                "e AS MATERIALIZED (SELECT rowid AS id, bm25(fts_exact, 1.0, {HEADING_WEIGHT}) AS r FROM fts_exact
                   WHERE fts_exact MATCH ?2 {f})"
            ),
        ];
        let mut joins = String::new();
        let mut wheres = String::new();
        if let Some(p) = &compiled.phrases {
            args.push(p.clone());
            ctes.push(format!(
                "p AS MATERIALIZED (SELECT rowid AS id FROM fts_exact
                   WHERE fts_exact MATCH ?{} {f})",
                args.len()
            ));
            joins += " JOIN p ON p.id = s.id";
        }
        if let Some(x) = &compiled.excluded_phrases {
            args.push(x.clone());
            ctes.push(format!(
                "x AS MATERIALIZED (SELECT rowid AS id FROM fts_exact
                   WHERE fts_exact MATCH ?{} {f})",
                args.len()
            ));
            wheres += " WHERE s.id NOT IN (SELECT id FROM x)";
        }
        let sql = format!(
            "WITH {} SELECT s.id,
               (s.r + coalesce(e.r, 0.0) * {EXACT_BOOST}) * coalesce(w.w, 1.0) AS score
             FROM s{joins} LEFT JOIN e ON e.id = s.id LEFT JOIN fts_weight w ON w.id = s.id{wheres}
             ORDER BY score, s.id LIMIT {}",
            ctes.join(", "),
            limit
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

impl SearchEngine for Fts5Engine {
    fn name(&self) -> &'static str {
        "fts5"
    }

    fn create(&self, conn: &Connection) -> Result<()> {
        conn.execute_batch(SCHEMA)?;
        Ok(())
    }

    fn add(&self, conn: &Connection, key: &UnitsKey, units: &[UnitText<'_>]) -> Result<()> {
        let mut exact = conn
            .prepare_cached("INSERT INTO fts_exact (rowid, body, heading) VALUES (?1, ?2, ?3)")?;
        let mut stem =
            conn.prepare_cached("INSERT INTO fts_stem (rowid, body, heading) VALUES (?1, ?2, ?3)")?;
        let mut weight =
            conn.prepare_cached("INSERT OR REPLACE INTO fts_weight (id, w) VALUES (?1, ?2)")?;
        for unit in units.iter().filter(|u| u.n < MAX_UNITS) {
            let id = row_id(key.doc, unit.n);
            exact.execute(params![id, unit.text, unit.heading])?;
            stem.execute(params![id, unit.text, unit.heading])?;
            if unit.weight.is_finite() && (unit.weight - 1.0).abs() > f64::EPSILON {
                weight.execute(params![id, unit.weight.clamp(0.01, 100.0)])?;
            }
        }
        Ok(())
    }

    fn remove(&self, conn: &Connection, hash: &ContentHash) -> Result<()> {
        let docs: Vec<i64> = conn
            .prepare_cached("SELECT id FROM docs WHERE hash = ?1")?
            .query_map([hash], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for doc in docs {
            let (lo, hi) = (row_id(doc, 0), row_id(doc + 1, 0));
            for table in ["fts_exact", "fts_stem"] {
                conn.prepare_cached(&format!(
                    "DELETE FROM {table} WHERE rowid >= ?1 AND rowid < ?2"
                ))?
                .execute([lo, hi])?;
            }
            conn.prepare_cached("DELETE FROM fts_weight WHERE id >= ?1 AND id < ?2")?
                .execute([lo, hi])?;
        }
        Ok(())
    }

    fn search(
        &self,
        conn: &Connection,
        query: &Query,
        filter: Option<&[ContentHash]>,
        limit: usize,
    ) -> Result<EngineResults> {
        if filter.is_some_and(<[_]>::is_empty) || limit == 0 {
            return Ok(EngineResults::default());
        }
        // Typo fallback: only for positive words that match nothing anywhere.
        let mut query = query.clone();
        let mut corrections = Vec::new();
        let words: Vec<String> = query
            .positive_terms()
            .filter_map(|t| match t {
                Term::Word(w) => Some(w.clone()),
                Term::Phrase(_) => None,
            })
            .collect();
        for word in words {
            if Self::found(conn, &word)? {
                continue;
            }
            if let Some(to) = Self::suggestion(conn, &word)? {
                if Self::found(conn, &to)? {
                    query = query.replace_word(&word, &to);
                    corrections.push(Correction { from: word, to });
                }
            }
        }
        let Some(compiled) = compile(&query) else {
            return Ok(EngineResults::default());
        };
        if let Some(hashes) = filter {
            Self::set_filter(conn, hashes)?;
        }
        let rows = Self::run(conn, &compiled, filter.is_some(), limit)?;
        let mut docs: HashMap<i64, Option<(ContentHash, u32)>> = HashMap::new();
        let mut doc_stmt = conn.prepare_cached("SELECT hash, gen FROM docs WHERE id = ?1")?;
        let mut hits = Vec::with_capacity(rows.len());
        for (id, score) in rows {
            let doc = id >> UNIT_BITS;
            let key = match docs.get(&doc) {
                Some(key) => *key,
                None => {
                    let key = doc_stmt
                        .query_row([doc], |r| Ok((r.get(0)?, r.get(1)?)))
                        .optional()?;
                    docs.insert(doc, key);
                    key
                }
            };
            // Rows and their `docs` row change in one transaction: a hit without one
            // cannot happen, but would be dropped rather than shown with other text.
            if let Some((hash, gen)) = key {
                hits.push(UnitHit {
                    hash,
                    gen,
                    n: (id & i64::from(MAX_UNITS - 1)) as u32,
                    score: -score,
                });
            }
        }
        Ok(EngineResults { hits, corrections })
    }

    fn size(&self, conn: &Connection) -> Result<u64> {
        // dbstat (when compiled in) gives the engine's own pages; otherwise the share
        // of the whole file is unknown and the whole file is reported.
        let own: rusqlite::Result<Option<i64>> = conn.query_row(
            "SELECT sum(pgsize) FROM dbstat WHERE name LIKE 'fts\\_%' ESCAPE '\\'",
            [],
            |r| r.get(0),
        );
        if let Ok(Some(bytes)) = own {
            return Ok(u64::try_from(bytes).unwrap_or(0));
        }
        let (pages, size): (i64, i64) = conn.query_row(
            "SELECT page_count, page_size FROM pragma_page_count(), pragma_page_size()",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(u64::try_from(pages * size).unwrap_or(0))
    }

    fn rebuild(
        &self,
        conn: &Connection,
        next: &mut dyn FnMut() -> Result<Option<StoredDoc>>,
    ) -> Result<()> {
        conn.execute_batch(
            "DROP TABLE IF EXISTS fts_exact; DROP TABLE IF EXISTS fts_stem;
             DROP TABLE IF EXISTS fts_vocab_tri; DROP TABLE IF EXISTS fts_vocab;
             DROP TABLE IF EXISTS fts_weight;",
        )?;
        self.create(conn)?;
        while let Some((key, units)) = next()? {
            let texts: Vec<UnitText<'_>> = units.iter().map(|u| u.as_text()).collect();
            self.add(conn, &key, &texts)?;
        }
        self.maintain(conn)
    }

    fn maintain(&self, conn: &Connection) -> Result<()> {
        let units: i64 = conn.query_row("SELECT count(*) FROM units", [], |r| r.get(0))?;
        let min_doc = if units < SMALL_INDEX_UNITS { 1 } else { 2 };
        conn.execute_batch(
            "CREATE VIRTUAL TABLE IF NOT EXISTS temp.fts_exact_terms
               USING fts5vocab(main, fts_exact, row);
             DELETE FROM fts_vocab;",
        )?;
        conn.execute(
            "INSERT INTO fts_vocab (term, doc)
             SELECT term, doc FROM temp.fts_exact_terms
             WHERE doc >= ?1 AND length(term) BETWEEN 3 AND 30",
            [min_doc],
        )?;
        conn.execute_batch("INSERT INTO fts_vocab_tri (fts_vocab_tri) VALUES ('rebuild');")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::query::parse;

    #[test]
    fn queries_compile_to_quoted_fts5_expressions() {
        let c = compile(&parse(
            r#"grapple "ice dragon" fire OR frost -lair -"red wyrm""#,
        ))
        .unwrap();
        assert_eq!(
            c.stem,
            r#"("grapple" AND "ice dragon" AND ("fire" OR "frost")) NOT "lair""#
        );
        assert_eq!(
            c.exact,
            r#"("grapple" AND "ice dragon" AND ("fire" OR "frost"))"#
        );
        assert_eq!(c.phrases.as_deref(), Some(r#""ice dragon""#));
        assert_eq!(c.excluded_phrases.as_deref(), Some(r#""red wyrm""#));
        assert!(compile(&parse("-only")).is_none());
        // FTS5 syntax in user text is only ever quoted text.
        let c = compile(&parse(r#"a" OR NEAR(b c) col:d"#)).unwrap();
        assert!(!c.stem.contains("NEAR("), "{}", c.stem);
    }
}
