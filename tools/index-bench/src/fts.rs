//! SQLite FTS5: two contentless tables (FTS5 has one tokenizer per table) over the same
//! compressed text store — `fts_exact` (`unicode61 remove_diacritics 2`) and `fts_stem`
//! (`porter unicode61 remove_diacritics 2`). Contentless with `contentless_delete=1`, so the
//! text is stored once (in the text store) and pages can still be deleted per book.

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use anyhow::{bail, Result};
use rusqlite::{params, Connection};
use serde_json::json;

use crate::common::{self, unit_doc_ord, unit_id, Paths, PAGES_SQL};
use crate::engine::{Engine, Hit, Mode, TypoOutcome};

pub const EXACT_BOOST: f64 = 1.5;
pub const COMMIT_EVERY_BOOKS: usize = 200;

pub const SCHEMA: &str = "
CREATE VIRTUAL TABLE fts_exact USING fts5(body,
  tokenize = 'unicode61 remove_diacritics 2', content = '', contentless_delete = 1);
CREATE VIRTUAL TABLE fts_stem USING fts5(body,
  tokenize = 'porter unicode61 remove_diacritics 2', content = '', contentless_delete = 1);
";

pub fn query_pragmas(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA cache_size = -65536; PRAGMA mmap_size = 2147483648; PRAGMA temp_store = MEMORY;",
    )?;
    Ok(())
}

/// Builds the FTS5 tables over (a subset of) the text store.
pub fn build(paths: &Paths, db: &Path, every: usize, optimize: bool) -> Result<serde_json::Value> {
    if db.exists() {
        bail!("{} exists; delete it first", db.display());
    }
    let conn = common::open_rw(db)?;
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
    query_pragmas(&conn)?;
    conn.execute_batch(SCHEMA)?;
    let text = common::open_ro(&paths.text_store())?;
    let docs = common::load_docs(&text, every)?;
    let mut stmt = text.prepare(PAGES_SQL)?;
    let mut decomp = zstd::bulk::Decompressor::new()?;
    let t0 = Instant::now();
    let (mut pages, mut bytes) = (0u64, 0u64);
    conn.execute_batch("BEGIN")?;
    {
        let mut del_e = conn.prepare("DELETE FROM fts_exact WHERE rowid >= ?1 AND rowid < ?2")?;
        let mut del_s = conn.prepare("DELETE FROM fts_stem WHERE rowid >= ?1 AND rowid < ?2")?;
        let mut ins_e = conn.prepare("INSERT INTO fts_exact (rowid, body) VALUES (?1, ?2)")?;
        let mut ins_s = conn.prepare("INSERT INTO fts_stem (rowid, body) VALUES (?1, ?2)")?;
        for (i, d) in docs.iter().enumerate() {
            let (lo, hi) = (unit_id(d.ord, 0), unit_id(d.ord + 1, 0));
            del_e.execute([lo, hi])?;
            del_s.execute([lo, hi])?;
            for (n, body) in common::load_pages(&mut stmt, d.ord, &mut decomp)? {
                let id = unit_id(d.ord, n);
                ins_e.execute(params![id, body])?;
                ins_s.execute(params![id, body])?;
                pages += 1;
                bytes += body.len() as u64;
            }
            if (i + 1) % COMMIT_EVERY_BOOKS == 0 {
                conn.execute_batch("COMMIT; BEGIN")?;
                eprintln!(
                    "fts5: {}/{} books, {pages} pages, {:.0}s",
                    i + 1,
                    docs.len(),
                    t0.elapsed().as_secs_f64()
                );
            }
        }
    }
    conn.execute_batch("COMMIT")?;
    let insert_s = t0.elapsed().as_secs_f64();
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
    let size_before_optimize = common::sqlite_size(db)?;
    let t1 = Instant::now();
    if optimize {
        conn.execute_batch(
            "INSERT INTO fts_exact (fts_exact) VALUES ('optimize');
             INSERT INTO fts_stem (fts_stem) VALUES ('optimize');
             PRAGMA wal_checkpoint(TRUNCATE);",
        )?;
    }
    let optimize_s = t1.elapsed().as_secs_f64();
    let size_after_optimize = common::sqlite_size(db)?;
    // VACUUM to report the steady-state size (optimize leaves free pages behind); in WAL
    // mode VACUUM writes through the WAL, so checkpoint it away before measuring.
    let t2 = Instant::now();
    conn.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")?;
    let vacuum_s = t2.elapsed().as_secs_f64();
    let fts_bytes = common::sqlite_size(db)?;
    let per_table = table_sizes(&conn)?;

    // Typo substitute: a vocabulary of the exact table + a trigram index over it.
    let t3 = Instant::now();
    conn.execute_batch(
        "CREATE VIRTUAL TABLE temp.vocab_live USING fts5vocab('main', 'fts_exact', 'row');
         CREATE TABLE vocab (id INTEGER PRIMARY KEY, term TEXT NOT NULL UNIQUE, doc INTEGER NOT NULL);
         INSERT INTO vocab (term, doc)
           SELECT term, doc FROM temp.vocab_live WHERE doc >= 2 AND length(term) BETWEEN 3 AND 30;
         CREATE VIRTUAL TABLE vocab_tri USING fts5(term, tokenize = 'trigram',
           content = 'vocab', content_rowid = 'id', detail = 'none');
         INSERT INTO vocab_tri (vocab_tri) VALUES ('rebuild');",
    )?;
    let vocab_s = t3.elapsed().as_secs_f64();
    let vocab_terms: i64 = conn.query_row("SELECT count(*) FROM vocab", [], |r| r.get(0))?;
    let all_terms: i64 =
        conn.query_row("SELECT count(*) FROM temp.vocab_live", [], |r| r.get(0))?;
    conn.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")?;
    let with_vocab = common::sqlite_size(db)?;
    Ok(json!({
        "engine": "fts5",
        "every": every,
        "books": docs.len(),
        "pages": pages,
        "text_bytes": bytes,
        "insert_seconds": insert_s,
        "optimize_seconds": optimize_s,
        "vacuum_seconds": vacuum_s,
        "build_seconds": insert_s + optimize_s,
        "fts_bytes_before_optimize": size_before_optimize,
        "fts_bytes_after_optimize_unvacuumed": size_after_optimize,
        "fts_bytes": fts_bytes,
        "per_table_bytes": per_table,
        "typo_vocab_seconds": vocab_s,
        "vocab_terms_doc_ge_2": vocab_terms,
        "terms_exact_table": all_terms,
        "fts_bytes_with_typo_vocab": with_vocab,
    }))
}

fn table_sizes(conn: &Connection) -> Result<serde_json::Value> {
    // dbstat is compiled into the bundled SQLite of rusqlite? Fall back to page counts.
    let res: rusqlite::Result<Vec<(String, i64)>> = (|| {
        let mut stmt = conn.prepare(
            "SELECT name, sum(pgsize) FROM dbstat GROUP BY name ORDER BY 2 DESC LIMIT 12",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    })();
    Ok(match res {
        Ok(v) => json!(v.into_iter().collect::<HashMap<_, _>>()),
        Err(e) => json!(format!("dbstat unavailable: {e}")),
    })
}

pub struct FtsEngine {
    pub conn: Connection,
    ord_hash: HashMap<i64, Vec<u8>>,
}

pub fn quote(word: &str) -> String {
    format!("\"{}\"", word.replace('"', "\"\""))
}

impl FtsEngine {
    pub fn open(paths: &Paths, db: &Path) -> Result<Self> {
        let conn = common::open_ro(db)?;
        query_pragmas(&conn)?;
        conn.execute(
            "ATTACH DATABASE ?1 AS t",
            [paths.text_store().display().to_string()],
        )?;
        let mut ord_hash = HashMap::new();
        {
            let mut stmt = conn.prepare("SELECT ord, hash FROM t.docs")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
            for r in rows {
                let (o, h) = r?;
                ord_hash.insert(o, h);
            }
        }
        // The filter table lives in temp (the app would join the attached catalog).
        conn.execute_batch("CREATE TEMP TABLE filter (ord INTEGER PRIMARY KEY)")?;
        Ok(FtsEngine { conn, ord_hash })
    }

    fn rows_to_hits(&self, ids: Vec<i64>) -> Vec<Hit> {
        ids.into_iter()
            .map(|id| {
                (
                    self.ord_hash
                        .get(&unit_doc_ord(id))
                        .cloned()
                        .unwrap_or_default(),
                    id & 0xFFFF,
                )
            })
            .collect()
    }

    fn ids(&self, sql: &str, p: &[&dyn rusqlite::ToSql]) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare_cached(sql)?;
        let rows = stmt.query_map(p, |r| r.get::<_, i64>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Brute-force alternative for the typo fallback: scan the whole vocabulary.
    pub fn typo_scan(&self, word: &str) -> Result<Option<String>> {
        let w = word.to_lowercase();
        let mut stmt = self.conn.prepare_cached("SELECT term, doc FROM vocab")?;
        let mut rows = stmt.query([])?;
        let mut best: Option<(String, i64)> = None;
        while let Some(r) = rows.next()? {
            let term: String = r.get(0)?;
            if term.len().abs_diff(w.len()) > 1 || term == w {
                continue;
            }
            if common::osa_distance(&term, &w) == 1 {
                let doc: i64 = r.get(1)?;
                if best.as_ref().is_none_or(|(_, d)| doc > *d) {
                    best = Some((term, doc));
                }
            }
        }
        Ok(best.map(|(t, _)| t))
    }
}

const FILTER: &str = "AND (rowid >> 16) IN (SELECT ord FROM temp.filter)";

impl Engine for FtsEngine {
    fn name(&self) -> &'static str {
        "fts5"
    }

    fn set_filter(&mut self, hashes: &[Vec<u8>]) -> Result<()> {
        let by_hash: HashMap<&Vec<u8>, i64> = self.ord_hash.iter().map(|(o, h)| (h, *o)).collect();
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM temp.filter", [])?;
        {
            let mut ins = tx.prepare("INSERT INTO temp.filter (ord) VALUES (?1)")?;
            for h in hashes {
                if let Some(o) = by_hash.get(h) {
                    ins.execute([o])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn search(&mut self, text: &str, filtered: bool, mode: Mode, k: usize) -> Result<Vec<Hit>> {
        let words: Vec<String> = text.split_whitespace().map(quote).collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let and_q = words.join(" ");
        let f = if filtered { FILTER } else { "" };
        let ids = match mode {
            Mode::StemOnly => {
                let sql = format!(
                    "SELECT rowid FROM fts_stem WHERE fts_stem MATCH ?1 {f} ORDER BY rank LIMIT ?2"
                );
                self.ids(&sql, &[&and_q, &(k as i64)])?
            }
            Mode::Combined => {
                // Both tables are matched in full and joined on the row id; exact matches
                // add a bonus. "and" (default): the exact table answers the same AND query,
                // so the bonus applies when every word matches exactly. "or": the exact
                // table answers an OR query, whose bm25 sums the words that match exactly
                // (per-word bonus like Tantivy's Should(body^1.5, body_stem)), at the cost
                // of matching far more rows. (Restricting the exact side with
                // `rowid IN (SELECT id FROM s)` was tried first: seconds to minutes per
                // query, FTS5 re-runs the match per row id.)
                let exact_q = match std::env::var("FTS_COMBINED").as_deref() {
                    Ok("or") => words.join(" OR "),
                    _ => and_q.clone(),
                };
                let sql = format!(
                    "WITH s AS MATERIALIZED (
                       SELECT rowid AS id, bm25(fts_stem) AS r FROM fts_stem
                       WHERE fts_stem MATCH ?1 {f}),
                     e AS MATERIALIZED (
                       SELECT rowid AS id, bm25(fts_exact) AS r FROM fts_exact
                       WHERE fts_exact MATCH ?2 {f})
                     SELECT s.id FROM s LEFT JOIN e ON e.id = s.id
                     ORDER BY s.r + coalesce(e.r, 0.0) * {EXACT_BOOST} LIMIT ?3"
                );
                self.ids(&sql, &[&and_q, &exact_q, &(k as i64)])?
            }
        };
        Ok(self.rows_to_hits(ids))
    }

    fn phrase(&mut self, text: &str, filtered: bool, k: usize) -> Result<Vec<Hit>> {
        let f = if filtered { FILTER } else { "" };
        let sql = format!(
            "SELECT rowid FROM fts_exact WHERE fts_exact MATCH ?1 {f} ORDER BY rank LIMIT ?2"
        );
        let ids = self.ids(&sql, &[&quote(text), &(k as i64)])?;
        Ok(self.rows_to_hits(ids))
    }

    fn typo(&mut self, word: &str, k: usize) -> Result<TypoOutcome> {
        let w = word.to_lowercase();
        let exact_doc_freq: i64 = self.conn.query_row(
            "SELECT coalesce((SELECT doc FROM vocab WHERE term = ?1), 0)",
            [&w],
            |r| r.get(0),
        )?;
        // Candidates sharing a trigram, then edit distance 1 in Rust, most frequent wins.
        let chars: Vec<char> = w.chars().collect();
        let mut suggestion = None;
        if chars.len() >= 3 {
            let tris: Vec<String> = chars
                .windows(3)
                .map(|t| quote(&t.iter().collect::<String>()))
                .collect();
            let q = tris.join(" OR ");
            let mut stmt = self.conn.prepare_cached(
                "SELECT v.term, v.doc FROM vocab_tri JOIN vocab v ON v.id = vocab_tri.rowid
                 WHERE vocab_tri MATCH ?1 AND length(v.term) BETWEEN ?2 AND ?3",
            )?;
            let mut rows =
                stmt.query(params![q, chars.len() as i64 - 1, chars.len() as i64 + 1])?;
            let mut best: Option<(String, i64)> = None;
            while let Some(r) = rows.next()? {
                let term: String = r.get(0)?;
                if term != w && common::osa_distance(&term, &w) == 1 {
                    let doc: i64 = r.get(1)?;
                    if best.as_ref().is_none_or(|(_, d)| doc > *d) {
                        best = Some((term, doc));
                    }
                }
            }
            suggestion = best.map(|(t, _)| t);
        }
        let hits = match &suggestion {
            Some(s) => self.phrase(s, false, k)?.len(),
            None => 0,
        };
        Ok(TypoOutcome {
            exact_doc_freq: exact_doc_freq as u64,
            suggestion,
            hits,
        })
    }
}
