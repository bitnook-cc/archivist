//! Concurrent reader in another process (§5.5): this process writes (Tantivy: delete +
//! re-add books, commit, merge, garbage-collect; FTS5: the same in WAL transactions) while
//! a child process searches in a loop and checks that every searcher sees a consistent
//! index (the page count never changes, because each commit replaces whole books).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::{json, Value};
use tantivy::collector::TopDocs;
use tantivy::{Index, IndexWriter, ReloadPolicy, TantivyDocument, Term};

use crate::common::{self, unit_id, Paths, Rng, PAGES_SQL};
use crate::engine::{Engine, Mode};
use crate::fts;
use crate::queries::WORD_QUERIES;
use crate::tant;

pub const SUBSET_EVERY: usize = 20;
const BOOKS_PER_COMMIT: usize = 10;

pub fn run(paths: &Paths, engine: &str, seconds: u64, reload_ms: u64) -> Result<Value> {
    let target = match engine {
        "tantivy" => paths.data.join("conc-tantivy"),
        _ => paths.data.join("conc-fts.sqlite3"),
    };
    remove(&target)?;
    eprintln!("concurrent: building the subset index (every {SUBSET_EVERY}th book)");
    let built = match engine {
        "tantivy" => tant::build(paths, &target, SUBSET_EVERY, Some(2), 200)?,
        _ => fts::build(paths, &target, SUBSET_EVERY, false)?,
    };
    let expected_pages = built["pages"].as_u64().unwrap();

    let out = paths.data.join(format!("conc-reader-{engine}.json"));
    let _ = std::fs::remove_file(&out);
    let mut child = Command::new(std::env::current_exe()?)
        .args(["--data", &paths.data.display().to_string(), "conc-reader"])
        .args(["--engine", engine, "--path", &target.display().to_string()])
        .args(["--seconds", &(seconds + 5).to_string()])
        .args(["--reload-ms", &reload_ms.to_string()])
        .args(["--expected-pages", &expected_pages.to_string()])
        .args(["--out", &out.display().to_string()])
        .spawn()
        .context("spawn reader")?;
    std::thread::sleep(Duration::from_secs(2));
    let writer = match engine {
        "tantivy" => tantivy_writer(paths, &target, seconds)?,
        _ => fts_writer(paths, &target, seconds)?,
    };
    let status = child.wait()?;
    let reader: Value = serde_json::from_str(&std::fs::read_to_string(&out)?)?;

    // After the reader has exited: does the leftover clean up?
    let after = if engine == "tantivy" {
        let files_before = std::fs::read_dir(&target)?.count();
        let index = Index::open_in_dir(&target)?;
        tant::register(&index);
        let w: IndexWriter<TantivyDocument> = index.writer_with_num_threads(1, 50_000_000)?;
        let gc = w.garbage_collect_files().wait()?;
        drop(w);
        let files_after = std::fs::read_dir(&target)?.count();
        json!({"files_before_gc": files_before, "deleted": gc.deleted_files.len(),
               "failed_to_delete": gc.failed_to_delete_files.len(), "files_after_gc": files_after})
    } else {
        json!(null)
    };
    let res = json!({
        "engine": engine, "seconds": seconds, "reader_reload_ms": reload_ms, "subset_books": built["books"], "subset_pages": expected_pages,
        "writer": writer, "reader": reader, "reader_exit_ok": status.success(), "gc_after_reader_exit": after,
    });
    remove(&target)?;
    Ok(res)
}

fn remove(p: &Path) -> Result<()> {
    if p.is_dir() {
        std::fs::remove_dir_all(p)?;
    } else {
        for s in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", p.display(), s));
        }
    }
    Ok(())
}

fn tantivy_writer(paths: &Paths, dir: &Path, seconds: u64) -> Result<Value> {
    let index = Index::open_in_dir(dir)?;
    tant::register(&index);
    let (_, f) = tant::schema();
    let mut writer: IndexWriter<TantivyDocument> = index.writer_with_num_threads(2, 200_000_000)?;
    let text = common::open_ro(&paths.text_store())?;
    let docs = common::load_docs(&text, SUBSET_EVERY)?;
    let mut stmt = text.prepare(PAGES_SQL)?;
    let mut decomp = zstd::bulk::Decompressor::new()?;
    let mut rng = Rng::new(7);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let (mut commits, mut merges, mut errors) = (0u32, 0u32, Vec::<String>::new());
    let (mut commit_failures, mut merge_failures, mut gave_up) = (0u32, 0u32, 0u32);
    let (mut gc_deleted, mut gc_failed) = (0usize, 0usize);
    let mut gen = 2u64;
    while Instant::now() < deadline {
        let batch = rng.sample(&docs, BOOKS_PER_COMMIT);
        // A failed commit is rolled back and the whole batch redone (what §4.3's
        // "step 2 is simply repeated" asks of the worker).
        let mut done = false;
        for _attempt in 0..5 {
            for d in &batch {
                writer.delete_term(Term::from_field_bytes(f.hash, &d.hash));
                for (n, body) in common::load_pages(&mut stmt, d.ord, &mut decomp)? {
                    writer.add_document(tant::make_doc(&f, &d.hash, gen, n as u64, &body))?;
                }
            }
            match writer.commit() {
                Ok(_) => {
                    commits += 1;
                    done = true;
                    break;
                }
                Err(e) => {
                    commit_failures += 1;
                    errors.push(format!("commit: {e}"));
                    if let Err(e) = writer.rollback() {
                        errors.push(format!("rollback: {e}"));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
        if !done {
            gave_up += 1;
        }
        gen += 1;
        if commits % 5 == 0 {
            let ids = index.searchable_segment_ids()?;
            if ids.len() > 1 {
                match writer.merge(&ids).wait() {
                    Ok(_) => merges += 1,
                    Err(e) => {
                        merge_failures += 1;
                        errors.push(format!("merge: {e}"));
                    }
                }
            }
            match writer.garbage_collect_files().wait() {
                Ok(gc) => {
                    gc_deleted += gc.deleted_files.len();
                    gc_failed += gc.failed_to_delete_files.len();
                }
                Err(e) => errors.push(format!("gc: {e}")),
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    writer.wait_merging_threads()?;
    errors.sort();
    errors.dedup();
    errors.truncate(10);
    // Final state, read after the writer is gone.
    let final_docs = index.reader()?.searcher().num_docs();
    Ok(
        json!({"commits": commits, "commit_failures": commit_failures, "batches_given_up": gave_up,
              "explicit_merges": merges, "merge_failures": merge_failures,
              "gc_deleted_files": gc_deleted, "gc_failed_to_delete_files": gc_failed,
              "final_num_docs": final_docs, "distinct_errors": errors}),
    )
}

fn fts_writer(paths: &Paths, db: &Path, seconds: u64) -> Result<Value> {
    let conn = common::open_rw(db)?;
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
    let text = common::open_ro(&paths.text_store())?;
    let docs = common::load_docs(&text, SUBSET_EVERY)?;
    let mut stmt = text.prepare(PAGES_SQL)?;
    let mut decomp = zstd::bulk::Decompressor::new()?;
    let mut rng = Rng::new(7);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let (mut commits, mut merges, mut checkpoints) = (0u32, 0u32, 0u32);
    let mut errors = Vec::<String>::new();
    let mut commit_ms = Vec::new();
    while Instant::now() < deadline {
        let t = Instant::now();
        let r: Result<()> = (|| {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            for d in rng.sample(&docs, BOOKS_PER_COMMIT) {
                let (lo, hi) = (unit_id(d.ord, 0), unit_id(d.ord + 1, 0));
                conn.execute(
                    "DELETE FROM fts_exact WHERE rowid >= ?1 AND rowid < ?2",
                    [lo, hi],
                )?;
                conn.execute(
                    "DELETE FROM fts_stem WHERE rowid >= ?1 AND rowid < ?2",
                    [lo, hi],
                )?;
                for (n, body) in common::load_pages(&mut stmt, d.ord, &mut decomp)? {
                    let id = unit_id(d.ord, n);
                    conn.execute(
                        "INSERT INTO fts_exact (rowid, body) VALUES (?1, ?2)",
                        rusqlite::params![id, body],
                    )?;
                    conn.execute(
                        "INSERT INTO fts_stem (rowid, body) VALUES (?1, ?2)",
                        rusqlite::params![id, body],
                    )?;
                }
            }
            conn.execute_batch("COMMIT")?;
            Ok(())
        })();
        match r {
            Ok(()) => {
                commits += 1;
                commit_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                errors.push(format!("write: {e}"));
            }
        }
        if commits % 5 == 0 {
            match conn.execute_batch(
                "INSERT INTO fts_stem (fts_stem, rank) VALUES ('merge', 500);
                 INSERT INTO fts_exact (fts_exact, rank) VALUES ('merge', 500);",
            ) {
                Ok(()) => merges += 1,
                Err(e) => errors.push(format!("merge: {e}")),
            }
            match conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(())) {
                Ok(()) => checkpoints += 1,
                Err(e) => errors.push(format!("checkpoint: {e}")),
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    errors.truncate(10);
    commit_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Ok(
        json!({"commits": commits, "merges": merges, "checkpoints": checkpoints, "errors": errors,
              "commit_ms_p50": commit_ms.get(commit_ms.len() / 2)}),
    )
}

/// The child process.
pub fn reader(
    paths: &Paths,
    engine: &str,
    path: &Path,
    seconds: u64,
    expected_pages: u64,
    reload_ms: u64,
    out: &PathBuf,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut rng = Rng::new(99);
    let (mut queries, mut errors, mut violations, mut reloads) = (0u64, 0u64, 0u64, 0u64);
    let mut messages: Vec<String> = Vec::new();
    let mut final_docs: Option<u64> = None;
    let mut lat = Vec::new();
    match engine {
        "tantivy" => {
            let index = Index::open_in_dir(path)?;
            tant::register(&index);
            let reader = index
                .reader_builder()
                .reload_policy(ReloadPolicy::Manual)
                .try_into()?;
            let mut eng = tant::TantivyEngine::open(path)?;
            let mut last_reload: Option<Instant> = None;
            let reload = |reader: &tantivy::IndexReader,
                          eng: &tant::TantivyEngine,
                          messages: &mut Vec<String>,
                          errors: &mut u64,
                          reloads: &mut u64| {
                for r in [reader.reload(), eng.reader.reload()] {
                    match r {
                        Ok(()) => *reloads += 1,
                        Err(e) => {
                            *errors += 1;
                            messages.push(format!("reload: {e}"));
                        }
                    }
                }
            };
            while Instant::now() < deadline {
                if last_reload.is_none_or(|t| t.elapsed() >= Duration::from_millis(reload_ms)) {
                    reload(&reader, &eng, &mut messages, &mut errors, &mut reloads);
                    last_reload = Some(Instant::now());
                }
                let searcher = reader.searcher();
                if searcher.num_docs() != expected_pages {
                    violations += 1;
                    messages.push(format!(
                        "num_docs {} != {expected_pages}",
                        searcher.num_docs()
                    ));
                }
                let q = WORD_QUERIES[rng.below(WORD_QUERIES.len())];
                let t = Instant::now();
                let r1 = eng.search(q, false, Mode::Combined, 50);
                let r2 = searcher.search(
                    &tantivy::query::AllQuery,
                    &TopDocs::with_limit(1).order_by_score(),
                );
                lat.push(t.elapsed());
                queries += 1;
                if let Err(e) = r1 {
                    errors += 1;
                    messages.push(format!("search: {e}"));
                }
                if let Err(e) = r2 {
                    errors += 1;
                    messages.push(format!("search-all: {e}"));
                }
            }
            reload(&reader, &eng, &mut messages, &mut errors, &mut reloads);
            final_docs = Some(reader.searcher().num_docs());
        }
        _ => {
            let mut eng = fts::FtsEngine::open(paths, path)?;
            while Instant::now() < deadline {
                let q = WORD_QUERIES[rng.below(WORD_QUERIES.len())];
                let t = Instant::now();
                let r: Result<()> = (|| {
                    eng.conn.execute_batch("BEGIN")?;
                    let n: i64 = eng
                        .conn
                        .query_row("SELECT count(*) FROM fts_stem", [], |r| r.get(0))?;
                    if n as u64 != expected_pages {
                        violations += 1;
                        messages.push(format!("count {n} != {expected_pages}"));
                    }
                    eng.search(q, false, Mode::Combined, 50)?;
                    eng.conn.execute_batch("COMMIT")?;
                    Ok(())
                })();
                lat.push(t.elapsed());
                queries += 1;
                reloads += 1;
                if let Err(e) = r {
                    let _ = eng.conn.execute_batch("ROLLBACK");
                    errors += 1;
                    messages.push(format!("{e}"));
                }
            }
        }
    }
    messages.dedup();
    messages.truncate(15);
    let res = json!({
        "queries": queries, "reloads_ok": reloads, "errors": errors, "consistency_violations": violations,
        "reload_ms": reload_ms, "final_num_docs": final_docs,
        "query_p50_ms": common::percentile(&lat, 50.0), "query_p95_ms": common::percentile(&lat, 95.0),
        "messages": messages,
    });
    std::fs::write(out, serde_json::to_string_pretty(&res)?)?;
    Ok(())
}
