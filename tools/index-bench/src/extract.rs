//! Step 1: read the ttrpg-indexer corpus (read-only) once and write the working text
//! store: one row per book (content hash), zstd-compressed page text per page.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OpenFlags};
use serde_json::json;

use crate::common::{self, unit_id, Paths, Rng};

pub const ZSTD_LEVEL: i32 = 3;

fn open_corpus(path: &Path) -> Result<Connection> {
    // URI with mode=ro: never writes the corpus, works with its WAL present.
    let uri = format!(
        "file:{}?mode=ro",
        path.display().to_string().replace('\\', "/")
    );
    let conn = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .context("open corpus read-only")?;
    Ok(conn)
}

pub fn run(corpus: &Path, paths: &Paths) -> Result<()> {
    std::fs::create_dir_all(&paths.data)?;
    for p in [paths.text_store(), paths.corpus_map()] {
        if p.exists() {
            bail!("{} exists; delete it to extract again", p.display());
        }
    }
    let src = open_corpus(corpus)?;
    let text = common::open_rw(&paths.text_store())?;
    text.execute_batch(
        "PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF;
         CREATE TABLE docs (
           ord   INTEGER PRIMARY KEY,
           hash  BLOB NOT NULL UNIQUE,
           gen   INTEGER NOT NULL,
           units INTEGER NOT NULL,
           chars INTEGER NOT NULL
         );
         -- id = ord << 16 | n  (n = 0-based page index)
         CREATE TABLE units (id INTEGER PRIMARY KEY, text BLOB NOT NULL);",
    )?;
    let map = common::open_rw(&paths.corpus_map())?;
    map.execute_batch(
        "CREATE TABLE doc_map (doc_id INTEGER PRIMARY KEY, hash BLOB NOT NULL, title TEXT NOT NULL);
         CREATE TABLE proxy_cases (id INTEGER PRIMARY KEY, query TEXT NOT NULL,
                                   hash BLOB NOT NULL, pages TEXT NOT NULL);",
    )?;

    // Books with page text, one per content hash (duplicates are indexed once).
    let mut docs: Vec<(i64, Vec<u8>, String)> = Vec::new();
    {
        let mut stmt = src.prepare(
            "SELECT d.id, d.sha256, d.filename FROM documents d
             WHERE EXISTS (SELECT 1 FROM pages p WHERE p.document_id = d.id) ORDER BY d.id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get(2)?))
        })?;
        for row in rows {
            let (id, sha, title) = row?;
            docs.push((id, hex_decode(&sha)?, title));
        }
    }
    let t0 = Instant::now();
    let mut seen: HashMap<Vec<u8>, i64> = HashMap::new();
    let mut comp = zstd::bulk::Compressor::new(ZSTD_LEVEL)?;
    let (mut pages_total, mut raw_total, mut comp_total) = (0u64, 0u64, 0u64);
    map.execute_batch("BEGIN")?;
    text.execute_batch("BEGIN")?;
    {
        let mut page_stmt = src.prepare(
            "SELECT page_number, text FROM pages WHERE document_id = ?1 ORDER BY page_number",
        )?;
        let mut ins_doc = text.prepare(
            "INSERT INTO docs (ord, hash, gen, units, chars) VALUES (?1, ?2, 1, ?3, ?4)",
        )?;
        let mut ins_unit = text.prepare("INSERT INTO units (id, text) VALUES (?1, ?2)")?;
        let mut ins_map =
            map.prepare("INSERT INTO doc_map (doc_id, hash, title) VALUES (?1, ?2, ?3)")?;
        let mut next_ord = 1i64;
        for (i, (id, hash, title)) in docs.iter().enumerate() {
            ins_map.execute(params![id, hash, title])?;
            if seen.contains_key(hash) {
                continue;
            }
            let ord = next_ord;
            next_ord += 1;
            seen.insert(hash.clone(), ord);
            let mut rows = page_stmt.query([id])?;
            let (mut units, mut chars) = (0i64, 0i64);
            while let Some(r) = rows.next()? {
                let page: i64 = r.get(0)?;
                let body: String = r.get(1)?;
                let n = page - 1;
                if !(0..=0xFFFF).contains(&n) {
                    bail!("page {page} of document {id} out of range");
                }
                let packed = comp.compress(body.as_bytes())?;
                raw_total += body.len() as u64;
                comp_total += packed.len() as u64;
                ins_unit.execute(params![unit_id(ord, n), packed])?;
                units += 1;
                chars += body.chars().count() as i64;
            }
            pages_total += units as u64;
            ins_doc.execute(params![ord, hash, units, chars])?;
            if i % 500 == 0 {
                eprintln!("extract: {i}/{} documents, {pages_total} pages", docs.len());
            }
        }
    }
    text.execute_batch("COMMIT")?;
    map.execute_batch("COMMIT")?;
    let secs = t0.elapsed().as_secs_f64();
    text.execute_batch("VACUUM")?;
    drop(text);

    let proxies = write_proxy_cases(&src, &map)?;
    let size = common::sqlite_size(&paths.text_store())?;
    let summary = json!({
        "documents_with_text": docs.len(),
        "books_unique_hashes": seen.len(),
        "pages": pages_total,
        "text_bytes_utf8": raw_total,
        "compressed_bytes": comp_total,
        "zstd_level": ZSTD_LEVEL,
        "ratio": raw_total as f64 / comp_total as f64,
        "text_store_bytes": size,
        "extract_seconds": secs,
        "proxy_cases": proxies,
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);
    common::write_json(&paths.results("extract"), &summary)
}

fn hex_decode(s: &str) -> Result<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        bail!("bad hex {s}");
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).context("bad hex"))
        .collect()
}

/// A mechanically derived *proxy* evaluation (not gold data): section headings that occur
/// in exactly one book; the query is the heading, the relevant pages are that book's pages
/// whose active section is the heading. It only compares the two engines' ranking on the
/// same text; it does not say whether either ranking is good for real questions.
fn write_proxy_cases(src: &Connection, map: &Connection) -> Result<usize> {
    let mut stmt = src.prepare(
        "SELECT ps.document_id, ps.page_number, ps.heading, ps.active_section, d.sha256
         FROM page_structure ps JOIN documents d ON d.id = ps.document_id
         WHERE ps.heading IS NOT NULL AND ps.confidence >= 0.6
         ORDER BY ps.document_id, ps.page_number",
    )?;
    // normalized heading -> set of hashes having it; and (hash, heading) -> first page
    let mut by_heading: BTreeMap<String, BTreeMap<String, Vec<i64>>> = BTreeMap::new();
    let mut section_pages: HashMap<(String, String), Vec<i64>> = HashMap::new();
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let page: i64 = r.get(1)?;
        let heading: String = r.get(2)?;
        let active: Option<String> = r.get(3)?;
        let sha: String = r.get(4)?;
        if let Some(a) = active {
            section_pages
                .entry((sha.clone(), normalize(&a)))
                .or_default()
                .push(page);
        }
        let h = normalize(&heading);
        if !good_heading(&h) {
            continue;
        }
        by_heading
            .entry(h)
            .or_default()
            .entry(sha)
            .or_default()
            .push(page);
    }
    let candidates: Vec<(String, String)> = by_heading
        .into_iter()
        .filter(|(_, books)| books.len() == 1)
        .map(|(h, books)| (h, books.into_keys().next().unwrap()))
        .collect();
    let chosen = Rng::new(0x5EED_0001).sample(&candidates, 100);
    let mut ins =
        map.prepare("INSERT INTO proxy_cases (query, hash, pages) VALUES (?1, ?2, ?3)")?;
    for (h, sha) in &chosen {
        let mut pages = section_pages
            .get(&(sha.clone(), h.clone()))
            .cloned()
            .unwrap_or_default();
        pages.sort_unstable();
        pages.dedup();
        ins.execute(params![h, hex_decode(sha)?, serde_json::to_string(&pages)?])?;
    }
    Ok(chosen.len())
}

fn normalize(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn good_heading(h: &str) -> bool {
    let words: Vec<&str> = h.split(' ').collect();
    if !(2..=5).contains(&words.len()) {
        return false;
    }
    if !words.iter().all(|w| {
        !w.is_empty()
            && w.chars()
                .all(|c| c.is_ascii_alphabetic() || c == '\'' || c == '-')
    }) {
        return false;
    }
    // Purchase watermarks and running heads carry no section meaning.
    if h.contains("order") || h.contains("chapter") {
        return false;
    }
    words.iter().filter(|w| w.len() >= 4).count() >= 2
}
