//! Latency, recall and typo measurements, the same code for both engines.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::{json, Value};

use crate::common::{self, percentile, Paths, Rng};
use crate::engine::{Engine, Hit, Mode};
use crate::queries::{self, EvalCase, PHRASES, TYPOS, WORD_QUERIES};

pub const FILTER_SIZE: usize = 3000;
pub const FILTER_SEED: u64 = 42;
pub const K: usize = 200;
pub const REPS: usize = 5;

fn stats(samples: &[Duration]) -> Value {
    json!({
        "n": samples.len(),
        "p50_ms": percentile(samples, 50.0),
        "p95_ms": percentile(samples, 95.0),
        "max_ms": percentile(samples, 100.0),
    })
}

/// The fixed 3,000-hash filter: hashes picked at random (seed 42) from all books.
pub fn filter_hashes(paths: &Paths) -> Result<Vec<Vec<u8>>> {
    let text = common::open_ro(&paths.text_store())?;
    let docs = common::load_docs(&text, 1)?;
    let hashes: Vec<Vec<u8>> = docs.into_iter().map(|d| d.hash).collect();
    Ok(Rng::new(FILTER_SEED).sample(&hashes, FILTER_SIZE))
}

pub fn run(paths: &Paths, eval: &Path, engine: &mut dyn Engine) -> Result<Value> {
    let filter = filter_hashes(paths)?;
    let t = Instant::now();
    engine.set_filter(&filter)?;
    let set_filter_ms = t.elapsed().as_secs_f64() * 1000.0;
    let name = engine.name();

    // Warm-up: every query in every variant once.
    for q in WORD_QUERIES {
        for filtered in [false, true] {
            for mode in [Mode::Combined, Mode::StemOnly] {
                engine.search(q, filtered, mode, K)?;
            }
        }
    }
    for p in PHRASES {
        engine.phrase(p, false, K)?;
        engine.phrase(p, true, K)?;
    }

    eprintln!("bench {name}: warm-up done");
    let mut lat: HashMap<&str, Vec<Duration>> = HashMap::new();
    let mut per_query_p50: Vec<(String, f64)> = Vec::new();
    let mut hit_counts: Vec<(String, usize, usize)> = Vec::new();
    for rep in 0..REPS {
        eprintln!("bench {name}: rep {rep}");
        for q in WORD_QUERIES {
            let mut first = Duration::ZERO;
            for (key, filtered, mode) in [
                ("words_combined", false, Mode::Combined),
                ("words_combined_filtered", true, Mode::Combined),
                ("words_stem", false, Mode::StemOnly),
                ("words_stem_filtered", true, Mode::StemOnly),
            ] {
                let t = Instant::now();
                let hits = engine.search(q, filtered, mode, K)?;
                let d = t.elapsed();
                lat.entry(key).or_default().push(d);
                if key == "words_combined_filtered" {
                    first = d;
                }
                if rep == 0 && key == "words_combined" {
                    let f = engine.search(q, true, mode, K)?.len();
                    hit_counts.push((q.to_string(), hits.len(), f));
                }
            }
            if rep == REPS - 1 {
                per_query_p50.push((q.to_string(), first.as_secs_f64() * 1000.0));
            }
        }
        for p in PHRASES {
            for (key, filtered) in [("phrase", false), ("phrase_filtered", true)] {
                let t = Instant::now();
                engine.phrase(p, filtered, K)?;
                lat.entry(key).or_default().push(t.elapsed());
            }
        }
    }
    per_query_p50.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());

    eprintln!("bench {name}: typos");
    // Typo fallback.
    let mut typos = Vec::new();
    let mut typo_lat = Vec::new();
    for (wrong, right) in TYPOS {
        engine.typo(wrong, K)?; // warm
        let t = Instant::now();
        let out = engine.typo(wrong, K)?;
        let d = t.elapsed();
        typo_lat.push(d);
        typos.push(json!({
            "typed": wrong, "intended": right,
            "exact_doc_freq": out.exact_doc_freq,
            "suggestion": out.suggestion,
            "correct": out.suggestion.as_deref() == Some(*right),
            "fallback_hits": out.hits,
            "ms": d.as_secs_f64() * 1000.0,
        }));
    }

    eprintln!("bench {name}: evaluation");
    // Evaluation.
    let map = common::open_ro(&paths.corpus_map())?;
    let gold = queries::load_gold(eval, &map)?;
    let proxy = queries::load_proxy(&map)?;
    let titles = titles(&map)?;
    let gold_res = evaluate(engine, &gold, &titles, true)?;
    let proxy_res = evaluate(engine, &proxy, &titles, false)?;

    // Ranking samples for the notes.
    let mut samples = serde_json::Map::new();
    for q in [
        "grapple check",
        "turn undead",
        "red dragon breath",
        "naval combat",
        "ice dragon encounter",
        "wild shape",
    ] {
        let hits = engine.search(q, false, Mode::Combined, 10)?;
        samples.insert(q.into(), json!(describe(&hits, &titles)));
    }

    let mut latency = serde_json::Map::new();
    for (k, v) in &lat {
        latency.insert(k.to_string(), stats(v));
    }
    latency.insert("typo_fallback".into(), stats(&typo_lat));
    Ok(json!({
        "engine": name,
        "word_queries": WORD_QUERIES.len(),
        "phrases": PHRASES.len(),
        "reps": REPS,
        "k": K,
        "filter_size": filter.len(),
        "set_filter_ms": set_filter_ms,
        "latency": latency,
        "slowest_filtered_combined": per_query_p50.iter().take(8).collect::<Vec<_>>(),
        "hit_counts_unfiltered_filtered": hit_counts,
        "typos": typos,
        "eval_gold": gold_res,
        "eval_proxy": proxy_res,
        "samples": samples,
    }))
}

fn titles(map: &rusqlite::Connection) -> Result<HashMap<Vec<u8>, String>> {
    let mut stmt = map.prepare("SELECT hash, title FROM doc_map ORDER BY doc_id DESC")?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<HashMap<_, _>>>()?)
}

fn describe(hits: &[Hit], titles: &HashMap<Vec<u8>, String>) -> Vec<String> {
    hits.iter()
        .map(|(h, n)| {
            format!(
                "{} p.{}",
                titles.get(h).map(String::as_str).unwrap_or("?"),
                n + 1
            )
        })
        .collect()
}

/// First `k` distinct books in ranked order.
fn books(hits: &[Hit], k: usize) -> Vec<Vec<u8>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (h, _) in hits {
        if seen.insert(h.clone()) {
            out.push(h.clone());
            if out.len() == k {
                break;
            }
        }
    }
    out
}

fn evaluate(
    engine: &mut dyn Engine,
    cases: &[EvalCase],
    titles: &HashMap<Vec<u8>, String>,
    verbose: bool,
) -> Result<Value> {
    let mut per_case = Vec::new();
    let mut sums: std::collections::BTreeMap<String, (f64, usize)> = Default::default();
    for c in cases {
        let hits = engine.search(&c.query, false, Mode::Combined, K)?;
        let mut row = serde_json::Map::new();
        row.insert("id".into(), json!(c.id));
        row.insert("query".into(), json!(c.query));
        row.insert("hits".into(), json!(hits.len()));
        for k in [10usize, 20] {
            let top: HashSet<&Hit> = hits.iter().take(k).collect();
            let rel_pages: Vec<Hit> = c
                .relevant
                .iter()
                .flat_map(|(h, ps)| ps.iter().map(move |p| (h.clone(), *p)))
                .collect();
            if !rel_pages.is_empty() {
                let found = rel_pages.iter().filter(|p| top.contains(p)).count();
                let recall = found as f64 / rel_pages.len() as f64;
                let any = f64::from(u8::from(found > 0));
                row.insert(format!("page_recall@{k}"), json!(recall));
                row.insert(format!("page_hit@{k}"), json!(any));
                let e = sums.entry(format!("page_recall@{k}")).or_default();
                e.0 += recall;
                e.1 += 1;
                let e = sums.entry(format!("page_hit@{k}")).or_default();
                e.0 += any;
                e.1 += 1;
            }
            let top_books: HashSet<Vec<u8>> = books(&hits, k).into_iter().collect();
            let rel_books: HashSet<&Vec<u8>> = c.relevant.iter().map(|(h, _)| h).collect();
            let found = rel_books.iter().filter(|h| top_books.contains(**h)).count();
            let recall = found as f64 / rel_books.len() as f64;
            row.insert(format!("book_recall@{k}"), json!(recall));
            let e = sums.entry(format!("book_recall@{k}")).or_default();
            e.0 += recall;
            e.1 += 1;
        }
        if verbose {
            row.insert(
                "top10".into(),
                json!(describe(&hits[..hits.len().min(10)], titles)),
            );
            let ranks: Vec<Value> = c
                .relevant
                .iter()
                .map(|(h, ps)| {
                    let page_rank = hits.iter().position(|(hh, n)| hh == h && (ps.is_empty() || ps.contains(n)));
                    let book_rank = books(&hits, K).iter().position(|b| b == h);
                    json!({"book": titles.get(h), "first_relevant_page_rank": page_rank.map(|r| r + 1), "book_rank": book_rank.map(|r| r + 1)})
                })
                .collect();
            row.insert("relevant_ranks".into(), json!(ranks));
        }
        per_case.push(Value::Object(row));
    }
    let mut mean = serde_json::Map::new();
    for (k, (s, n)) in sums {
        mean.insert(k, json!({"mean": s / n as f64, "cases": n}));
    }
    Ok(json!({ "cases": cases.len(), "mean": mean, "per_case": per_case }))
}
