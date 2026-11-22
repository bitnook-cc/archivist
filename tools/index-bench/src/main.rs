//! Phase 1a engine measurement (docs/indexing.md §9): Tantivy vs SQLite FTS5 over the
//! ttrpg-indexer corpus. See RESULTS.md for the method and the numbers.

mod bench;
mod common;
mod concurrent;
mod engine;
mod extract;
mod fts;
mod queries;
mod tant;

use std::path::PathBuf;

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use serde_json::json;
use tantivy::tokenizer::Language;

use common::Paths;

#[derive(Parser)]
struct Cli {
    /// Working directory for everything generated.
    #[arg(long, default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/data"))]
    data: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Read the corpus (read-only) into the compressed text store.
    Extract {
        #[arg(long)]
        corpus: PathBuf,
    },
    /// Build the Tantivy index from the text store.
    BuildTantivy {
        #[arg(long, default_value = "full")]
        label: String,
        /// Every k-th book only (deterministic subset).
        #[arg(long, default_value_t = 1)]
        every: usize,
        #[arg(long)]
        threads: Option<usize>,
        #[arg(long, default_value_t = 1000)]
        budget_mb: usize,
    },
    /// Build the FTS5 tables from the text store.
    BuildFts {
        #[arg(long, default_value = "full")]
        label: String,
        #[arg(long, default_value_t = 1)]
        every: usize,
        #[arg(long)]
        no_optimize: bool,
    },
    /// Latency, typo and recall measurements.
    Bench {
        #[arg(long)]
        engine: String,
        #[arg(long, default_value = "full")]
        label: String,
        #[arg(long)]
        eval: PathBuf,
    },
    /// Time single queries (diagnostics).
    Probe {
        #[arg(long)]
        engine: String,
        #[arg(long, default_value = "full")]
        label: String,
        #[arg(long)]
        filtered: bool,
        #[arg(long)]
        stem_only: bool,
        queries: Vec<String>,
    },
    /// Tokenizer facts: ligatures, diacritics, English and German stemming.
    Checks,
    /// Concurrent reader in another process while this one writes.
    Concurrent {
        #[arg(long)]
        engine: String,
        #[arg(long, default_value_t = 60)]
        seconds: u64,
        /// Tantivy reader: reload at most every this many ms (0 = before every query).
        #[arg(long, default_value_t = 0)]
        reload_ms: u64,
    },
    /// Internal: the reader process of `concurrent`.
    ConcReader {
        #[arg(long)]
        engine: String,
        #[arg(long)]
        path: PathBuf,
        #[arg(long)]
        seconds: u64,
        #[arg(long)]
        expected_pages: u64,
        #[arg(long, default_value_t = 0)]
        reload_ms: u64,
        #[arg(long)]
        out: PathBuf,
    },
}

fn main() -> Result<()> {
    // Deep SQLite/Tantivy query trees on Windows' 1 MB main-thread stack: run on a big one.
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(real_main)?
        .join()
        .map_err(|_| anyhow::anyhow!("main thread panicked"))?
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    let paths = Paths::new(&cli.data);
    match cli.cmd {
        Cmd::Extract { corpus } => extract::run(&corpus, &paths),
        Cmd::BuildTantivy {
            label,
            every,
            threads,
            budget_mb,
        } => {
            let res = tant::build(
                &paths,
                &paths.tantivy_dir(&label),
                every,
                threads,
                budget_mb,
            )?;
            println!("{}", serde_json::to_string_pretty(&res)?);
            common::write_json(&paths.results(&format!("build-tantivy-{label}")), &res)
        }
        Cmd::BuildFts {
            label,
            every,
            no_optimize,
        } => {
            let res = fts::build(&paths, &paths.fts_db(&label), every, !no_optimize)?;
            println!("{}", serde_json::to_string_pretty(&res)?);
            common::write_json(&paths.results(&format!("build-fts-{label}")), &res)
        }
        Cmd::Bench {
            engine,
            label,
            eval,
        } => {
            let res = match engine.as_str() {
                "tantivy" => {
                    let mut e = tant::TantivyEngine::open(&paths.tantivy_dir(&label))?;
                    bench::run(&paths, &eval, &mut e)?
                }
                "fts" => {
                    let mut e = fts::FtsEngine::open(&paths, &paths.fts_db(&label))?;
                    let mut res = bench::run(&paths, &eval, &mut e)?;
                    // The brute-force vocabulary scan, for comparison with the trigram table.
                    let mut scan = Vec::new();
                    for (wrong, _) in queries::TYPOS {
                        let t = std::time::Instant::now();
                        let s = e.typo_scan(wrong)?;
                        scan.push(json!({"typed": wrong, "suggestion": s, "ms": t.elapsed().as_secs_f64() * 1000.0}));
                    }
                    res["typo_vocab_scan"] = json!(scan);
                    res
                }
                other => bail!("unknown engine {other}"),
            };
            println!("{}", serde_json::to_string_pretty(&res)?);
            common::write_json(&paths.results(&format!("bench-{engine}-{label}")), &res)
        }
        Cmd::Checks => checks(&paths),
        Cmd::Probe {
            engine,
            label,
            filtered,
            stem_only,
            queries,
        } => {
            let mut e: Box<dyn engine::Engine> = match engine.as_str() {
                "tantivy" => Box::new(tant::TantivyEngine::open(&paths.tantivy_dir(&label))?),
                _ => Box::new(fts::FtsEngine::open(&paths, &paths.fts_db(&label))?),
            };
            e.set_filter(&bench::filter_hashes(&paths)?)?;
            let mode = if stem_only {
                engine::Mode::StemOnly
            } else {
                engine::Mode::Combined
            };
            for q in queries {
                for i in 0..3 {
                    let t = std::time::Instant::now();
                    let hits = e.search(&q, filtered, mode, bench::K)?;
                    eprintln!(
                        "{q:?} run {i}: {} hits, {:.1} ms",
                        hits.len(),
                        t.elapsed().as_secs_f64() * 1000.0
                    );
                }
            }
            Ok(())
        }
        Cmd::Concurrent {
            engine,
            seconds,
            reload_ms,
        } => {
            let res = concurrent::run(&paths, &engine, seconds, reload_ms)?;
            println!("{}", serde_json::to_string_pretty(&res)?);
            let name = format!("concurrent-{engine}-reload{reload_ms}");
            common::write_json(&paths.results(&name), &res)
        }
        Cmd::ConcReader {
            engine,
            path,
            seconds,
            expected_pages,
            reload_ms,
            out,
        } => concurrent::reader(
            &paths,
            &engine,
            &path,
            seconds,
            expected_pages,
            reload_ms,
            &out,
        ),
    }
}

fn checks(paths: &Paths) -> Result<()> {
    let samples = [
        "\u{FB01}reball \u{FB02}ying",
        "Übung Zaubersprüche Kreaturen",
        "grappling grappled grapples",
        "Angriffe angreifen Rüstungsklasse",
        "ＡＢＣ full-width",
    ];
    let mut out = serde_json::Map::new();
    let mut exact = tant::exact_analyzer();
    let mut en = tant::stem_analyzer(Language::English);
    let mut de = tant::stem_analyzer(Language::German);
    for s in samples {
        out.insert(
            format!("tantivy: {s}"),
            json!({
                "exact": tant::tokens(&mut exact, s),
                "stem_en": tant::tokens(&mut en, s),
                "stem_de": tant::tokens(&mut de, s),
            }),
        );
    }
    // FTS5: which of these does each tokenizer match?
    let conn = rusqlite::Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE VIRTUAL TABLE e USING fts5(b, tokenize = 'unicode61 remove_diacritics 2');
         CREATE VIRTUAL TABLE s USING fts5(b, tokenize = 'porter unicode61 remove_diacritics 2');",
    )?;
    for s in samples {
        conn.execute("INSERT INTO e (b) VALUES (?1)", [s])?;
        conn.execute("INSERT INTO s (b) VALUES (?1)", [s])?;
    }
    for (table, q) in [
        ("e", "fireball"),
        ("e", "\u{FB01}reball"),
        ("e", "ubung"),
        ("e", "abc"),
        ("s", "grapple"),
        ("s", "grappl"),
        ("s", "zauberspruch"),
        ("s", "angriff"),
    ] {
        let n: i64 = conn.query_row(
            &format!("SELECT count(*) FROM {table} WHERE {table} MATCH ?1"),
            [fts::quote(q)],
            |r| r.get(0),
        )?;
        out.insert(format!("fts5 {table} MATCH {q}"), json!(n));
    }
    out.insert("sqlite_version".into(), json!(rusqlite::version()));
    let v = serde_json::Value::Object(out);
    println!("{}", serde_json::to_string_pretty(&v)?);
    std::fs::create_dir_all(&paths.data)?;
    common::write_json(&paths.results("checks"), &v)
}
