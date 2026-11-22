# Phase 1a engine measurement: Tantivy vs SQLite FTS5

The measurement asked for in `docs/indexing.md` §9 (phase 1a, "Measurement and engine
decision") and §10 Q7. Measured on 2026-11-22 with this tool (`tools/index-bench`). The
owner makes the decision. This page states the numbers and a recommendation.

## Short answer

**Both engines meet every target in the §9 table.** Recall is the same within noise, so it
does not decide. Tantivy is 2–20× faster on queries, 4× faster to build, about 10% smaller,
and is the only one with German stemming, fuzzy search and ligature folding built in.
FTS5's advantage is architectural: one store, one transaction per document and plain SQL
joins. **Recommendation: Tantivy**, with two conditions taken from what this run found
(see "Concurrent reader"): the worker must roll back and redo a batch when a commit fails,
and the reader should reload on a timer instead of before every query. If the owner values
the single store above the margins below, FTS5 is a workable choice that passes every
criterion. Q7's own rule ("choose FTS5 if it meets every other target") would pick FTS5.
The reasons for not following that rule are under "Recommendation".

## Machine and versions

| | |
|---|---|
| CPU | Intel Core i9-14900K (24 cores / 32 threads) |
| RAM | 32 GB |
| Disk | Samsung 990 PRO 2 TB NVMe SSD (drive C:, which holds the data and the indexes) |
| OS | Windows 11 Home 10.0.26300 |
| Rust | 1.100.0, release profile |
| Tantivy | 0.27.0 (current stable), MmapDirectory |
| SQLite | 3.53.2 (bundled by rusqlite 0.40.2, the same rusqlite version as archivist-core) |
| zstd | crate 0.13.5, level 3, one frame per page, no dictionary |

## Corpus and method

- **Source**: `ttrpg-indexer/data/library.sqlite3`, opened `mode=ro` (its WAL caused no
  problem; nothing was written there). The `pages` table has 318,174 pages and 1.687 GB of
  text from 5,684 documents. Archivist indexes each content hash once, so duplicate files
  (same SHA-256) were folded together. That leaves **5,604 books and 315,896 pages,
  1.682 GB of UTF-8 text**. The per-page size numbers below are per these 315,896 pages.
  The corpus's own SHA-256 serves as the content hash.
- **Extracted text** (`extract`, 30 s, run once): a working SQLite store,
  `docs(ord, hash, gen, units, chars)` and `units(id, text)`. `text` is the zstd-compressed
  page and `id = ord << 16 | n`. Every build below starts from this store: it reads,
  decompresses and indexes. The real §4.1 `units` table keys pages by
  `(hash, gen, n)` WITHOUT ROWID and has more columns, which adds about 40 bytes per page
  (≈ 13 MB here).
- **Tantivy** (`build-tantivy`), schema of §4.2. `hash` is a bytes field, INDEXED (raw)
  and FAST. `gen` and `n` are u64 FAST|STORED. `body` and `body_stem` are text fields with
  freqs and positions and are **not stored**. `heading`, `quality` and `page_role` were left
  out because the corpus has nothing for them.
  - `body` analyzer: SimpleTokenizer → RemoveLong(40) → LowerCaser → AsciiFolding.
    AsciiFolding also folds ligatures and full-width forms, which is what NFKC would fix in
    PDF text. Tantivy has no NFKC filter as such.
  - `body_stem` analyzer: the same, plus the English Snowball stemmer.
  - Indexing: one `delete_term(hash)` and then the book's pages, as in §4.3 step 2. Commit
    every 200 books. Writer with Tantivy's default thread count (8 here) and a 1 GB budget.
    Wait for merges at the end.
- **FTS5** (`build-fts`): **two contentless tables** (`content=''`,
  `contentless_delete=1`) in one database file. They are needed because FTS5 has one
  tokenizer per table.
  - `fts_exact`: `unicode61 remove_diacritics 2`.
  - `fts_stem`: `porter unicode61 remove_diacritics 2`.
  - The row id is the text store's `id`, so the text is stored once (in the text store) and
    a book can be filtered or deleted by row id range. Each book's range is deleted before
    insert, and there is one transaction per 200 books. WAL with `synchronous=NORMAL`. At
    the end, `optimize` on both tables, then VACUUM (only to measure the steady size).
  - In an FTS5 design the text store and the FTS tables would be one file. Here they are
    two files and the sizes are added.
- **Queries**: 62 fixed 2–3 word TTRPG queries, 22 phrases and 12 misspellings, in
  `src/queries.rs`. "All words on the same page", best K = 200 pages (§6.2's first fetch),
  hits resolved to `(hash, n)`.
  - **Combined** mode: per word, a Should of exact (boost 1.5) and stemmed. Tantivy does
    this with `Should(TermQuery body^1.5, TermQuery body_stem)`, joined by Must. FTS5 does it
    with a stemmed MATCH plus an exact MATCH, joined on row id, score
    `bm25(stem) + 1.5·bm25(exact)`.
  - **Stem-only** mode for comparison.
  - **Warm**: one warm-up pass over every query and variant, then 5 repetitions. p50 and
    p95 are taken over all timings (62 × 5 = 310 per variant). The process was alone on
    the machine.
  - **Filter**: 3,000 hashes drawn at random (SplitMix64, seed 42) from the 5,604 books, so
    the filter covers about 54% of the corpus. Tantivy builds a `TermSetQuery` on `hash`
    **for every query** (included in the time), combined with Must. FTS5 uses a temp table
    of book ordinals and `rowid >> 16 IN (SELECT ord FROM temp.filter)`. The table is
    filled once (1 ms, not in the query time), standing in for the join on the attached
    catalog.
- **Evaluation** (`retrieval.json`): it has only **2 gold cases** (`ice_dragon_encounter`,
  `naval_combat_rules`). The query text is the `query` field of each case's plan file
  ("ice dragon encounter", "ship and naval combat rules"). Relevant results are the listed
  document ids and, where listed, the 1-based pages. Page recall counts listed pages in the
  top-k pages. Book recall counts relevant books among the first k distinct books.
  - Two cases cannot meet the "≥ 50 known questions" criterion, so a **proxy set** was
    added. It is mechanical and **not gold**: 100 section headings (from ttrpg-indexer's
    `page_structure`, confidence ≥ 0.6, 2–5 alphabetic words, found in exactly one book,
    seed 0x5EED0001). The query is the heading. The relevant pages are that book's pages
    whose active section is the heading. The proxy compares the two engines' ranking on
    identical text. It does not show that either ranking is good for real questions.
- **Concurrent reader** (`concurrent`): a 281-book subset (every 20th book, 16,813 pages)
  is indexed. This process then writes for 60 s while a **second process** searches in a
  loop.
  - Writer: 10 random books per batch, delete and re-add, commit. Every 5 commits, an
    explicit merge of all segments plus garbage collection (Tantivy), or an FTS5 `merge` and
    a WAL checkpoint (FTS5).
  - Reader check: the page count must stay 16,813 in every snapshot, because each commit
    replaces whole books.

## Results against the §9 criteria

| Criterion | Target | Tantivy | FTS5 | Pass |
|---|---|---|---|---|
| On-disk size (index + compressed text) | ≤ 1.5 GB for 318k pages | **1.21 GB**: index 612 MB + text 598 MB (3.83 KB/page) | **1.35 GB**: FTS 749 MB + text 598 MB (4.26 KB/page); 1.37 GB with the typo vocabulary | both |
| Build time from extracted text | ≤ 20 min for 318k pages | **16 s** (8 threads; searchable after 15 s). 25 s with 2 threads, 41 s with 1 thread | **62 s** (54 s inserts + 7.5 s optimize; single-threaded) | both |
| Query p95, 2–3 words, 3,000-hash filter, warm | ≤ 100 ms | **10.9 ms** (p50 9.7) | **23.5 ms** (p50 4.6, max 46) | both |
| Phrase query p95 | ≤ 200 ms | **3.5 ms** (filtered 11.5) | **33.4 ms** (filtered 33.6) | both |
| Recall@10 on the evaluation set | the better engine; a gap ≥ 5 points decides | gold (2 cases): book 0.67, page 0.00. Proxy (100): page 0.677, book 0.79 | gold: book 0.67, page 0.00. Proxy: page 0.677, book 0.79 | tie (gap 0 at @10; @20 page 0.743 vs 0.734) |
| Stemming, English and German | must be available | English and German (and the other Snowball languages) built in | English (porter) only. German needs a Snowball tokenizer extension. **The owner accepted English-only** (§10 Q7) | both (FTS5 by the owner's decision) |
| Typo fallback ("grappel" → "grapple") | available, or a workable substitute | `FuzzyTermQuery` distance 1: 11/12 correct suggestions, p95 2.1 ms | substitute: vocabulary table from `fts5vocab` (terms in ≥ 2 pages) plus a trigram FTS5 index over it, edit distance in Rust. 11/12 correct, p95 33 ms. +21 MB, +1.6 s build. Must be rebuilt or maintained as the index changes | both |
| Concurrent reader in another process on Windows | works | works, **with conditions**: see below | works: 0 errors, 0 inconsistent snapshots | both |

Notes on the table:

- **Unfiltered latency** for 2–3 words: Tantivy p50 0.74 ms / p95 1.5 ms. FTS5 p50 5.6 ms /
  p95 34.9 ms / max 91 ms. FTS5 is faster *with* the filter, because the filter drops rows
  before `bm25()` runs. Tantivy is slower with the filter: building the 3,000-term FST for
  every query and intersecting it costs about 9 ms. Building it once per catalog filter
  change would remove that.
- **FTS5's slowest queries are the common terms**: "hit points" 46 ms, "saving throw"
  40 ms, "attack of opportunity" 22 ms (filtered, combined). FTS5 computes bm25 for every
  matching row. Tantivy's slowest filtered query is 11 ms, and its slowest unfiltered query
  2.4 ms.
- **How the FTS5 combined query is written matters a lot**:
  - Restricting the exact-table match to the stemmed rows (`rowid IN (SELECT …)`) took
    3.5 s for "grapple check" and 140 s for "hit points".
  - The version measured matches both tables in full and joins them. The exact side uses
    the same AND query, so the bonus applies when every word matches exactly.
  - A per-word exact bonus (exact side as an OR query, closer to Tantivy) costs p95 81 ms
    unfiltered and 57 ms filtered (max 180 ms). That is still within the target but with
    little margin. Stem-only FTS5 has p95 21 ms. Results for all three are in `data/` when
    the benchmark is rerun.
- **Size per field (Tantivy)**: `body` 311 MB, `body_stem` 295 MB, `hash` 1.7 MB, `n`
  0.4 MB, doc store 3 MB. So the second (stemmed) field roughly doubles the index (the §4.4
  question). FTS5's two tables are 383 MB and 363 MB.
- **Settings estimate (§4.4)**: measured **≈ 3.9 KB/page with Tantivy** (≈ 4.3 KB with
  FTS5), against the 7 KB placeholder. The 14,800-page example would come to ≈ 57 MB.
  zstd level 3 compresses page text 3.83× (1.68 GB to 439 MB of frames). The text store
  file is 598 MB: SQLite page and overflow overhead on 4 KB pages adds about 160 MB. A
  larger page size or zstd dictionaries could reduce this, and it is the same for both
  engines.
- **Build speed**: Tantivy indexes ≈ 1.2 M pages/min (8 threads) or ≈ 460 k pages/min
  (1 thread). FTS5 indexes ≈ 310 k pages/min. In the app the limit will be PDF text
  extraction, not the index.

## Concurrent reader in another process (Windows)

| Run | Reader | Result |
|---|---|---|
| Tantivy, reader reloads before every query (≈ 1,700 reloads/s), writer **ignores** commit errors | 102,856 queries | **Problem found**: some commits fail with `Access is denied (os error 5)`. Tantivy writes `meta.json` atomically by renaming a temp file over it, and on Windows that rename fails while the other process has `meta.json` open for its reload. The writer continued after the failure, and the deletes of the failed batch were lost: **254 snapshots had 295 duplicate pages**. Reader errors: 0. |
| Same, but the writer **rolls back and redoes the batch** on a failed commit (§4.3: "step 2 is simply repeated") | 103,812 queries, 207,626 reloads | 9 of 169 commit attempts failed, all succeeded on retry. **0 inconsistent snapshots, 0 reader errors**, final page count correct. |
| Same, with the reader reloading at most every 500 ms (like `ReloadPolicy::OnCommitWithDelay`) | 593,984 queries | **0 commit failures**, 0 inconsistent snapshots, 0 errors. |
| FTS5, WAL, reader in a read transaction per query, writer with `BEGIN IMMEDIATE` per batch, `merge` and checkpoints | 31,461 queries | 0 errors, no SQLITE_BUSY, 0 inconsistent snapshots. Writer commit p50 253 ms per 10 books. |

- **Segment deletion with mmap on Windows was not a problem.** Garbage collection deleted
  about 1,350 segment files per run while the reader process had segments mapped, with 0
  failed deletions. After the reader exited, the next garbage collection found nothing
  left over.
- The explicit merges sometimes failed with "segments … could not be found". The same
  happened in the run with 0 commit failures. That is the test's explicit merge racing
  Tantivy's own background merges, and it is harmless.
- So Tantivy "works", but **the app's worker has to treat a failed commit as a failed
  batch** (roll back and redo). That is the §4.3 rule anyway, and the test shows it is
  required, not optional. Searchers should reload on a timer or on a change notice, not
  before every query. FTS5 needs neither precaution.

## Ranking: what differed

Both engines use BM25 (k1 = 1.2, b = 0.75) over the same text. The top 10 are almost
identical for every sample query ("grapple check", "turn undead", "red dragon breath",
"naval combat", "wild shape"). Usually the same pages appear, sometimes two neighbours swap
places. Differences that were seen:

- **Ligatures.** FTS5's `unicode61` does **not** fold the PDF ligatures `ﬁ`/`ﬂ` (or
  full-width letters): "ﬁreball" is not found by "fireball" (`checks` command). 8,074 of
  the corpus pages contain such ligatures. Tantivy's ASCII folding handles them. With FTS5,
  Archivist would have to NFKC-normalize text before indexing. That would belong in the
  §3.1 clean-up anyway, and then the difference goes away.
- **"ice dragon encounter" (gold)**: both engines rank the Drakenberg adventure 9th by book
  and the Monster Manual 3 26th–29th. Tantivy also has the FATEFORGE creatures book in its
  top 200 pages (book 40th), FTS5 does not. The listed relevant pages (Drakenberg pp. 20,
  22, 23) are in neither engine's top 20. Page 6 of the same book ranks first. The words
  are spread out, and the query is broader than the pages.
- **"ship and naval combat rules" (gold)**: identical. Limithron's guide is 6th by book,
  9th by page, in both.
- **Duplicates fill the list**: in both engines, three releases of the same book (different
  files, different hashes) take places 1–3 and 5–7 for the naval query. Book grouping alone
  does not fix that. Variant grouping (phase 3) would.
- **Typo suggestions** are identical. "beholdr" becomes "behold" in both, because "behold"
  is a real, more frequent word at distance 1. Several "misspellings" do exist in the
  OCR'd corpus ("firebal" on 2 pages, "initative" on 15), so a fallback that only starts
  when a term finds nothing would not start for those.

## Recommendation

**Tantivy**, as the design already assumes. Reasons:

1. **The margins are large where users feel them.** Filtered p95 is 11 ms against 24 ms,
   and unfiltered p95 is 1.5 ms against 35 ms. FTS5's tail grows with common words. FTS5
   is near the limit (p95 57–81 ms) as soon as ranking does what §6.2 asks for (a per-word
   exact-match bonus).
2. **Features without extensions**: German and other stemmers per book (§10 Q8b),
   distance-1 fuzzy search directly on the term dictionary, and ligature and full-width
   folding. With FTS5, the typo fallback needs a vocabulary and trigram table that must be
   kept in step with the index. German stemming needs a C tokenizer extension, which the
   owner has deferred.
3. **Size and build**: 1.21 GB against 1.35 GB, 16 s against 62 s. Both are far inside the
   targets, so this is a minor reason.
4. **Recall** does not separate them: the same BM25 gives the same results on this
   evaluation.

What speaks for FTS5, and would be lost: one file, one transaction per document (no §4.3
cross-store ordering), filtering by joining the attached catalog, and a reader that just
works with WAL. Q7's rule as written ("choose FTS5 if it meets every other target") would
pick FTS5, because it does meet every target. The recommendation departs from that rule
for the reasons above, and because the one real Tantivy risk this run found (commits
failing under a concurrent reader on Windows) is handled by the §4.3 retry the design
already requires.

**Conditions if Tantivy is chosen**, to carry into phase 1b:

- The worker rolls back and redoes the whole batch when `commit()` fails, and tests
  include a reader process reloading in a tight loop.
- Readers reload on `OnCommitWithDelay` or on a timer, not before every query.
- Build the hash-filter `TermSetQuery` once per catalog filter, not once per query.
- Keep the stemmed field (it is half the index, ≈ 0.95 KB/page). The size target still
  holds with a wide margin.

## Caveats

- **Evaluation**: only 2 gold cases exist, far from the ≥ 50 the criterion asks for. The
  100-case proxy is mechanical and only compares the engines with each other. The recall
  criterion should be re-run once `retrieval.json` has real judged questions:
  `cargo run --release -- bench --engine tantivy|fts --eval <path>`.
- **Machine**: a fast desktop (i9-14900K, NVMe). On a laptop, absolute times will be
  several times higher. Both engines would still pass by a wide margin, except possibly
  FTS5's per-word-bonus variant.
- The concurrent test runs on a 281-book subset (merges finish quickly, so there are many
  more commit/merge/reload cycles per minute than on the full index). The 60 s runs are
  stress tests, not a proof.
- Heading boosts and quality down-weighting (§6.2) were not measured, because the corpus
  has no clean headings. Both engines can express them: a boosted field in Tantivy, a
  column weight in FTS5's `bm25()`.
- Snippet generation (§6.2) was not measured. Both engines would read the page from the
  compressed store.
- The working indexes and text store were deleted after the run. `data/result-*.json`
  (gitignored) keep the raw numbers.

## Reproducing

```sh
cd tools/index-bench
cargo build --release
B=target/release/index-bench
$B extract --corpus <ttrpg-indexer>/data/library.sqlite3   # read-only, ~30 s
$B build-tantivy                       # [--threads N --budget-mb M --every K]
$B build-fts                           # [--every K --no-optimize]
$B bench --engine tantivy --eval <ttrpg-indexer>/evaluations/retrieval.json
$B bench --engine fts     --eval <…>   # FTS_COMBINED=or for the per-word exact bonus
$B checks                              # tokenizer facts (ligatures, stemmers)
$B concurrent --engine tantivy --seconds 60 --reload-ms 0   # and 500
$B concurrent --engine fts --seconds 60
```

Everything is written under `data/` (gitignored). The peak disk use of a full run is about
2 GB.
