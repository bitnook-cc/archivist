//! Tantivy: schema of §4.2 (without heading/quality/page_role, which the corpus lacks),
//! build from the text store, and the search side.

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use serde_json::json;
use tantivy::collector::TopDocs;
use tantivy::query::{
    BooleanQuery, BoostQuery, FuzzyTermQuery, Occur, PhraseQuery, Query, TermQuery, TermSetQuery,
};
use tantivy::schema::{
    Field, IndexRecordOption, Schema, TextFieldIndexing, TextOptions, FAST, INDEXED, STORED,
};
use tantivy::tokenizer::{
    AsciiFoldingFilter, Language, LowerCaser, RemoveLongFilter, SimpleTokenizer, Stemmer,
    TextAnalyzer, TokenStream,
};
use tantivy::{DocAddress, Index, IndexReader, IndexWriter, ReloadPolicy, TantivyDocument, Term};

use crate::common::{self, Paths, PAGES_SQL};
use crate::engine::{Engine, Hit, Mode, TypoOutcome};

pub const EXACT_BOOST: f32 = 1.5;
pub const COMMIT_EVERY_BOOKS: usize = 200;

#[derive(Clone, Copy)]
pub struct Fields {
    pub hash: Field,
    pub gen: Field,
    pub n: Field,
    pub body: Field,
    pub body_stem: Field,
}

pub fn schema() -> (Schema, Fields) {
    let mut sb = Schema::builder();
    let hash = sb.add_bytes_field("hash", INDEXED | FAST);
    let gen = sb.add_u64_field("gen", FAST | STORED);
    let n = sb.add_u64_field("n", FAST | STORED);
    let text = |tok: &str| {
        TextOptions::default().set_indexing_options(
            TextFieldIndexing::default()
                .set_tokenizer(tok)
                .set_index_option(IndexRecordOption::WithFreqsAndPositions),
        )
    };
    // Not stored: the text lives compressed in the text store (§4.1).
    let body = sb.add_text_field("body", text("exact"));
    let body_stem = sb.add_text_field("body_stem", text("stem_en"));
    (
        sb.build(),
        Fields {
            hash,
            gen,
            n,
            body,
            body_stem,
        },
    )
}

/// Unstemmed: split on non-alphanumerics, lowercase, fold diacritics and ligatures to ASCII
/// ("ﬁre" → "fire", "Übung" → "ubung"). NFKC itself is not a Tantivy filter; ASCII folding
/// covers what NFKC would fix in PDF text (ligatures, full-width forms) for Latin script.
pub fn exact_analyzer() -> TextAnalyzer {
    TextAnalyzer::builder(SimpleTokenizer::default())
        .filter(RemoveLongFilter::limit(40))
        .filter(LowerCaser)
        .filter(AsciiFoldingFilter)
        .build()
}

pub fn stem_analyzer(lang: Language) -> TextAnalyzer {
    TextAnalyzer::builder(SimpleTokenizer::default())
        .filter(RemoveLongFilter::limit(40))
        .filter(LowerCaser)
        .filter(AsciiFoldingFilter)
        .filter(Stemmer::new(lang))
        .build()
}

pub fn register(index: &Index) {
    index.tokenizers().register("exact", exact_analyzer());
    index
        .tokenizers()
        .register("stem_en", stem_analyzer(Language::English));
}

pub fn tokens(an: &mut TextAnalyzer, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut ts = an.token_stream(text);
    while ts.advance() {
        out.push(ts.token().text.clone());
    }
    out
}

pub fn make_doc(f: &Fields, hash: &[u8], gen: u64, n: u64, text: &str) -> TantivyDocument {
    let mut doc = TantivyDocument::new();
    doc.add_bytes(f.hash, hash);
    doc.add_u64(f.gen, gen);
    doc.add_u64(f.n, n);
    doc.add_text(f.body, text);
    doc.add_text(f.body_stem, text);
    doc
}

/// Builds an index over (a subset of) the text store. Returns the measurements.
pub fn build(
    paths: &Paths,
    dir: &Path,
    every: usize,
    threads: Option<usize>,
    budget_mb: usize,
) -> Result<serde_json::Value> {
    if dir.exists() {
        bail!("{} exists; delete it first", dir.display());
    }
    std::fs::create_dir_all(dir)?;
    let (schema, f) = schema();
    let index = Index::create_in_dir(dir, schema)?;
    register(&index);
    let budget = budget_mb * 1_000_000;
    let mut writer: IndexWriter<TantivyDocument> = match threads {
        Some(t) => index.writer_with_num_threads(t, budget)?,
        None => index.writer(budget)?,
    };
    let text = common::open_ro(&paths.text_store())?;
    let docs = common::load_docs(&text, every)?;
    let mut stmt = text.prepare(PAGES_SQL)?;
    let mut decomp = zstd::bulk::Decompressor::new()?;
    let t0 = Instant::now();
    let (mut pages, mut bytes, mut commits) = (0u64, 0u64, 0u32);
    let mut commit_ms = Vec::new();
    for (i, d) in docs.iter().enumerate() {
        // §4.3 step 2: delete the hash, then add its pages.
        writer.delete_term(Term::from_field_bytes(f.hash, &d.hash));
        for (n, body) in common::load_pages(&mut stmt, d.ord, &mut decomp)? {
            bytes += body.len() as u64;
            pages += 1;
            writer.add_document(make_doc(&f, &d.hash, 1, n as u64, &body))?;
        }
        if (i + 1) % COMMIT_EVERY_BOOKS == 0 {
            let c = Instant::now();
            writer.commit()?;
            commit_ms.push(c.elapsed().as_millis() as u64);
            commits += 1;
            eprintln!(
                "tantivy: {}/{} books, {pages} pages, {:.0}s",
                i + 1,
                docs.len(),
                t0.elapsed().as_secs_f64()
            );
        }
    }
    writer.commit()?;
    commits += 1;
    let searchable_s = t0.elapsed().as_secs_f64();
    writer.wait_merging_threads()?;
    let total_s = t0.elapsed().as_secs_f64();

    let reader = index.reader()?;
    let searcher = reader.searcher();
    let usage = searcher.space_usage()?;
    let mut per_field: HashMap<String, u64> = HashMap::new();
    for seg in usage.segments() {
        for part in [
            seg.termdict(),
            seg.postings(),
            seg.positions(),
            seg.fast_fields(),
            seg.fieldnorms(),
        ] {
            for fu in part.fields() {
                *per_field.entry(fu.field_name().to_string()).or_default() +=
                    fu.total().get_bytes();
            }
        }
    }
    let index_bytes = common::dir_size(dir)?;
    Ok(json!({
        "engine": "tantivy",
        "every": every,
        "books": docs.len(),
        "pages": pages,
        "text_bytes": bytes,
        "threads": threads.map(|t| t as i64).unwrap_or(-1),
        "budget_mb": budget_mb,
        "commits": commits,
        "commit_ms_p50": median(&mut commit_ms),
        "searchable_seconds": searchable_s,
        "build_seconds": total_s,
        "segments": searcher.segment_readers().len(),
        "index_bytes": index_bytes,
        "per_field_bytes": per_field,
        "store_bytes": usage.segments().iter().map(|s| s.store().total().get_bytes()).sum::<u64>(),
    }))
}

fn median(v: &mut [u64]) -> u64 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[v.len() / 2]
}

pub struct TantivyEngine {
    pub reader: IndexReader,
    pub f: Fields,
    exact: TextAnalyzer,
    stem: TextAnalyzer,
    filter: Vec<Vec<u8>>,
}

impl TantivyEngine {
    pub fn open(dir: &Path) -> Result<Self> {
        let index = Index::open_in_dir(dir).context("open tantivy index")?;
        register(&index);
        let (_, f) = schema();
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()?;
        Ok(TantivyEngine {
            reader,
            f,
            exact: exact_analyzer(),
            stem: stem_analyzer(Language::English),
            filter: Vec::new(),
        })
    }

    fn word_query(&mut self, text: &str, mode: Mode) -> Option<Box<dyn Query>> {
        let mut musts: Vec<(Occur, Box<dyn Query>)> = Vec::new();
        for word in text.split_whitespace() {
            let e = tokens(&mut self.exact, word);
            let s = tokens(&mut self.stem, word);
            if e.is_empty() {
                continue;
            }
            let stem_q = field_query(self.f.body_stem, &s);
            let q: Box<dyn Query> = match mode {
                Mode::StemOnly => stem_q,
                Mode::Combined => Box::new(BooleanQuery::new(vec![
                    (
                        Occur::Should,
                        Box::new(BoostQuery::new(field_query(self.f.body, &e), EXACT_BOOST)),
                    ),
                    (Occur::Should, stem_q),
                ])),
            };
            musts.push((Occur::Must, q));
        }
        if musts.is_empty() {
            None
        } else {
            Some(Box::new(BooleanQuery::new(musts)))
        }
    }

    fn with_filter(&self, q: Box<dyn Query>, filtered: bool) -> Box<dyn Query> {
        if !filtered {
            return q;
        }
        // Built per query, as the app would from the catalog's hash set (§6.1).
        let terms = self
            .filter
            .iter()
            .map(|h| Term::from_field_bytes(self.f.hash, h));
        Box::new(BooleanQuery::new(vec![
            (Occur::Must, q),
            (Occur::Must, Box::new(TermSetQuery::new(terms))),
        ]))
    }

    pub fn run(&self, q: &dyn Query, k: usize) -> Result<Vec<Hit>> {
        let searcher = self.reader.searcher();
        let top = searcher.search(q, &TopDocs::with_limit(k).order_by_score())?;
        resolve(&searcher, self.f, top.into_iter().map(|(_, a)| a))
    }
}

/// Reads `(hash, n)` of each hit from the fast fields.
pub fn resolve(
    searcher: &tantivy::Searcher,
    _f: Fields,
    addrs: impl Iterator<Item = DocAddress>,
) -> Result<Vec<Hit>> {
    let mut cols = HashMap::new();
    let mut out = Vec::new();
    for a in addrs {
        if let std::collections::hash_map::Entry::Vacant(e) = cols.entry(a.segment_ord) {
            let ff = searcher.segment_reader(a.segment_ord).fast_fields();
            let h = ff.bytes("hash")?.context("hash column")?;
            let n = ff.u64("n")?;
            e.insert((h, n));
        }
        let (h, n) = &cols[&a.segment_ord];
        let mut buf = Vec::new();
        if let Some(ord) = h.term_ords(a.doc_id).next() {
            h.ord_to_bytes(ord, &mut buf)?;
        }
        out.push((buf, n.first(a.doc_id).unwrap_or(0) as i64));
    }
    Ok(out)
}

fn field_query(field: Field, toks: &[String]) -> Box<dyn Query> {
    if toks.len() == 1 {
        Box::new(TermQuery::new(
            Term::from_field_text(field, &toks[0]),
            IndexRecordOption::WithFreqs,
        ))
    } else {
        Box::new(PhraseQuery::new(
            toks.iter()
                .map(|t| Term::from_field_text(field, t))
                .collect(),
        ))
    }
}

impl Engine for TantivyEngine {
    fn name(&self) -> &'static str {
        "tantivy"
    }

    fn set_filter(&mut self, hashes: &[Vec<u8>]) -> Result<()> {
        self.filter = hashes.to_vec();
        Ok(())
    }

    fn search(&mut self, text: &str, filtered: bool, mode: Mode, k: usize) -> Result<Vec<Hit>> {
        let Some(q) = self.word_query(text, mode) else {
            return Ok(Vec::new());
        };
        let q = self.with_filter(q, filtered);
        self.run(q.as_ref(), k)
    }

    fn phrase(&mut self, text: &str, filtered: bool, k: usize) -> Result<Vec<Hit>> {
        let toks = tokens(&mut self.exact, text);
        if toks.is_empty() {
            return Ok(Vec::new());
        }
        let q = self.with_filter(field_query(self.f.body, &toks), filtered);
        self.run(q.as_ref(), k)
    }

    fn typo(&mut self, word: &str, k: usize) -> Result<TypoOutcome> {
        let toks = tokens(&mut self.exact, word);
        let Some(t) = toks.first() else {
            return Ok(TypoOutcome::default());
        };
        let term = Term::from_field_text(self.f.body, t);
        let searcher = self.reader.searcher();
        let exact_doc_freq = searcher.doc_freq(&term)?;
        // "Did you mean": the most frequent term at distance 1 in the term dictionary.
        let fuzzy = FuzzyTermQuery::new(term.clone(), 1, true);
        let mut freq: HashMap<Vec<u8>, u64> = HashMap::new();
        for seg in searcher.segment_readers() {
            let inv = seg.inverted_index(self.f.body)?;
            let mut stream = inv.terms().search(fuzzy.automaton()?).into_stream()?;
            while stream.advance() {
                *freq.entry(stream.key().to_vec()).or_default() += stream.value().doc_freq as u64;
            }
        }
        let suggestion = freq
            .into_iter()
            .filter(|(k, _)| k.as_slice() != t.as_bytes())
            .max_by_key(|(_, v)| *v)
            .map(|(k, _)| String::from_utf8_lossy(&k).into_owned());
        // The fallback search itself: the fuzzy query (all distance-1 variants).
        let hits = self.run(&fuzzy, k)?.len();
        Ok(TypoOutcome {
            exact_doc_freq,
            suggestion,
            hits,
        })
    }
}
