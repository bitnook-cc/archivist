# Indexing: search inside your books

Status: **draft for discussion** · builds on `docs/design.md`
Storage: Tantivy for full-text search + a small SQLite store for exact data (§4), to be
confirmed by a measurement in phase 1a (§9, open question 7)
Inspired by `ttrpg-indexer` (a page-level PDF index used as a retrieval layer for an AI
agent); this document says what Archivist takes from it, what it does differently, and
how the index is shaped so AI models can answer questions from it later.

> **Revision 2 (review I1–I13, 2026-11-22).** Changes after the owner's second review
> (`docs/review.md`, "Indexing plan") and the separate review
> (`docs/reviews/2026-11-22-app-and-indexing.md`):
>
> | Finding | What changed | Where |
> |---|---|---|
> | I1 stale catalog facts | The index holds **content only**. Place, tags, title and file type are no longer copied; every filter is resolved in the catalog at query time to a set of content hashes. No change feed is needed. | §4, §4.2, §6.1 |
> | I2 text bound to verified content | A file is read only after its size, mtime and "still on this computer" are checked against the catalog; after extraction it is checked again and re-hashed. Any mismatch discards the result. | §5.3 |
> | I3 replacing a document | Each extraction of a hash is a **generation**. Search documents carry `(hash, generation, unit)`, never row ids. A fixed write order across both stores, replayable after a crash. `hash` is indexed. | §4.1, §4.2, §4.3 |
> | I4 clean-up rule | Eligibility per content state (present, online-only, missing, excluded, superseded) and a purge rule based on locations, with a retention period. | §4.6, §5.1 |
> | I5 CLI/MCP while the app is open | A read-only library handle (no lock, no stamp). The indexing worker moves to the core with an `archivist index` command and its own index lock; the app only schedules it. | §5.2, §5.5 |
> | I6 passage size | Phase 1 searches **pages** (PDF) and **sections** (EPUB); no overlapping passages. Passages for embeddings are derived later. The result limit counts books. | §4.1, §6.2, §7.4 |
> | I7 locators, highlights | Citations use the full hash plus physical page index (PDF) or spine item plus character offset (EPUB). A reader entry point opens an exact file. Highlights come from the reader searching the page, not from offset mapping. Citations follow `supersedes`. | §6.3, §6.4, §7.1 |
> | I8 where the index lives | `%LOCALAPPDATA%` (not roaming), macOS caches folder. The index records the library root; a copied library gets its own index. The on/off switch is per computer. | §4.5, §2.1 |
> | I9 sizes | Measured figures from the `ttrpg-indexer` database; page text compressed; Settings example corrected. | §4.4, §2.1 |
> | I10 Tantivy not measured | Phase 1a measures Tantivy and SQLite FTS5 on the 318k-page corpus against stated criteria; the evaluation set moves into phase 1. | §9, §10 Q7 |
> | I11 text quality | Clean-up rules (reading order, hyphens, ligatures, headers/footers, garbage layers, storefront watermarks); `needs_ocr` per page; unstemmed field always plus a stemmed field; `INDEX_VERSION`. | §3.1, §3.2, §4.2, §10 Q8 |
> | I12 AI access | Honest limits for CLI/MCP, book text treated as untrusted input, MCP enablement per computer. Still phase 4. | §7.1, §7.3, §10 Q10 |
> | I13 first milestone | Phase 1 starts with a small end-to-end milestone (one rulebook, one supplement, five repeat conditions). | §9 |
>
> **Revision 3 (after the second-review fixes landed, PR #2).** The plan now builds on
> what the fixes put in the code instead of planning it: the shared "open only if still
> local" helper (`cloud::ensure_local` / `cloud::open_local`, C13), the size-and-mtime
> contract extraction already follows (C21) and the design's acceptance rule for derived
> results (D6.3), PDF text from the PDFium helper only (no PDF parser in the app any more,
> X2/X3) with its timeout and crash rules, the `excluded` location state (C29), library
> sessions in the app (S13), and the scale test for the main screen's commands (D6.4).
> Changed: §3, §4.6, §5.1, §5.2, §5.3, §9.

## 1. Goals

1. **Turn indexing on or off per library, on this computer.** Off by default; one clear
   switch with an honest estimate of disk space and time before it starts.
2. **Search inside books**: find pages ("grapple", "ice dragon lair") across a library,
   see where they are (book, page), and open the reader on that page of that exact file
   with the words highlighted.
3. **No AI in the first iteration.** Everything is local, lexical and fast.
4. **Shaped for AI from day one**: the index stores *evidence with stable citations* so a
   model (in the app, or an external agent like Claude Code/Codex) can later answer
   questions like ttrpg-indexer's "how do grappling rules differ between editions?" by
   searching, reading cited pages and answering with clickable citations — without the
   index ever generating answers itself. What an external agent reads is bounded per call
   but cannot be fully controlled (§7.3).

### Non-goals (first iteration)

- OCR of scanned pages (designed for, built in phase 2).
- AI answers, embeddings/semantic search (designed for, phase 4).
- Comics text: speech bubbles are images; comics are searched by their details and tags
  as today. (ComicInfo summaries, if present, could be indexed later.)
- Editing or annotating books.

## 2. What the user sees

### 2.1 Turning it on

Settings › **Search inside files** (per library, on this computer):

> **Search inside files** — Lets you search the text of your PDFs and eBooks and jump to
> the page. Archivist reads each file once, in the background, and keeps the text on this
> computer. Nothing leaves your computer.
>
> About **14,800 pages** in **312 files** · up to **100 MB** and roughly **20 minutes**.
> [ Turn on ]

- The estimate uses page counts already known (PDF info) or file sizes, multiplied by the
  measured bytes per page (§4.4); once indexing runs, the figures of the first files
  replace the default. The time per page is measured in phase 1a.
- When turned on: a calm progress line in the library ("Reading the text of your books…
  1,240 of 14,800 pages") with Pause. Indexing runs at low priority and pauses while a
  scan, Organize or look-up runs in the app.
- Turning it **off** stops indexing and asks: *Keep the text index (search comes back
  instantly if you turn it on again)* or *Delete it (frees 95 MB)*.
- The switch and the "prompt dismissed" flag are **per computer**, like look-up
  approvals: they live in `indexing.json` in the local folder of §4.5, keyed by library
  id and root, never in `library.toml` (which is shared between computers). Turning it on
  at home does not turn it on at work; each computer builds its own index.
- Indexing is **never turned on automatically**. After the first scan, a library that
  holds a lot of text gets a one-time prompt ("Also make the text of your books
  searchable?" with the estimate): TTRPG and Books libraries, and any other library whose
  PDFs/EPUBs add up to a meaningful amount of text (e.g. ≥ 20 such files or ≥ 2,000
  estimated pages, from PDF info). Comics libraries are not prompted (little to read),
  but the switch exists. Dismissing the prompt is remembered per library on this
  computer.
- Online-only files are never downloaded for indexing; they are indexed when they become
  available on this computer, and a quiet note says how many are waiting (§5.1).

### 2.2 Searching

The existing search box gets a scope switch: **Titles** (today's behaviour) | **Inside
books**. Inside-books results are pages, grouped by book:

> **Player's Handbook** · D&D › 5e › Core Rules · *p. 195* · 3 matches
> “…you can use the Attack action to make a special melee attack, a **grapple**. If you're
> able to make multiple attacks…”

- Clicking a result opens the reader on that page **of the file that matched** — a hit in
  a map supplement opens the supplement, not the item's main book — and highlights the
  matched words (§6.4). Arrow keys move between matches in the book.
- Filters reuse what exists: the hierarchy (system/edition), tags ("Browse by"), file
  type, reading status, plus *page kind* once page roles exist (phase 3). All of them are
  answered by the catalog at the moment of the search (§6.1), so a rename, re-tag or
  merge — in the app, the CLI, on another computer or by a restore — shows up at once.
- Query syntax, kept simple: words (all must appear on the same page, forgiving endings:
  "grappling" finds "grapple"), `"exact phrase"`, `-word` to exclude, `OR` for
  alternatives. A misspelled word that finds nothing falls back to close spellings
  ("grappel" → "grapple").
- The result list shows up to **50 books**, each with its best 3 pages and "more in this
  book" (§6.2).
- Duplicates (same content) show once; known variants of the same product (print-friendly,
  low-ink) collapse into one result with "also in 2 other versions" (phase 3).
- Printed page numbers are shown when the PDF defines page labels ("p. 195" rather than
  "PDF page 197"); both are kept.
- A book that is online-only but was indexed earlier still appears, marked "online-only";
  opening it offers the usual download (with the existing consent), never downloads
  silently.

## 3. What gets indexed

| Source | Search unit | How |
|---|---|---|
| PDF | page | PDFium in the crash-isolated `archivist-render` helper, the only place the app reads PDFs (review X2/X3: no PDF parser in the app process). Its `--info` mode already gives analysis and look-ups the details and the first pages' text (at most 100,000 characters), which is not enough for an index; a new one-shot `--text` mode returns every page's text, page label (`FPDF_GetPageLabel`), the outline/bookmarks and per-page character counts as JSON lines, so a book of any size streams without a limit on the whole. |
| EPUB | section | Each spine document is split into sections of at most ~8,000 characters at block boundaries (headings, paragraphs). A section records its spine index and the character range it covers within that spine document's text (§6.3). |
| Plain text / HTML | section | Same as EPUB, the file being one "spine document". |
| Comics, images | – | Not indexed (no text). |

Also recorded per page, cheaply, for later phases:

- `needs_ocr` **per page** (mixed PDFs have scanned and born-digital pages): a page with
  fewer than ~100 characters, or whose text layer fails the quality check of §3.1, is
  flagged → phase 2 OCR queue. ttrpg-indexer's per-document rule (total chars <
  max(100, 50 × pages) or < 25 % of pages with text) is kept as a document-level summary
  for the progress note ("12 books look scanned").
- The outline gives chapter/section context for every page ("Chapter 9: Combat ›
  Grappling") — better than ttrpg-indexer's heading heuristics, which remain a fallback
  for PDFs without bookmarks.

### 3.1 Text clean-up and quality

Extracted text is cleaned once, at extraction, and the cleaned text is what is stored,
searched and later sent to a model. Each rule is tested on the evaluation set (§9).

| Problem | Rule |
|---|---|
| **Reading order** in multi-column layouts | PDFium returns text in content-stream order, which is usually right for publisher PDFs and sometimes interleaves columns. Phase 1 keeps PDFium's order and measures it: the evaluation set includes two-column rulebooks, and phrase queries that fail because of column interleaving are counted. If the rate is high, a column-aware ordering from character boxes (`FPDFText_GetCharBox`) is added before phase 4. Word-level search ("all words on the page") is unaffected by order. |
| **Hyphenation** at line ends | "grap-␤ple" is joined to "grapple" when the line ends in a hyphen and the next line starts with a lowercase letter. A real compound split at a line break ("half-␤orc") keeps its hyphen when the hyphenated form occurs elsewhere in the same book more often than the joined one. The rule is checked on the evaluation set, not assumed. |
| **Ligatures** and look-alike characters | Text is NFKC-normalised for searching (ﬁ → fi, ﬂ → fl, full-width forms); soft hyphens and zero-width characters are removed. The stored text keeps the same normalisation, so snippets and search agree. |
| **Repeated headers and footers** | Lines that repeat (after replacing digits) at the top or bottom of more than half of a document's pages are marked as running heads. They are kept in the stored text (they help a reader orient) but excluded from the searchable fields, so "Player's Handbook" printed on every page does not make every page a hit. |
| **Garbage text layers** (text present but wrong: broken font encodings, OCR junk) | A per-page quality score: share of letters among non-space characters, share of private-use and replacement characters (U+FFFD), share of tokens that look like words. Pages below the threshold are stored with `quality = 'poor'`, flagged `needs_ocr`, and searched with a lower weight until OCR (phase 2) replaces them. |
| **Storefront watermarks** (buyer's name, e-mail, order number on every page) | Detected per document: a line at the page edge that repeats on most pages and contains an e-mail address, an order or transaction number, or "licensed to"/"prepared for". Such lines are **removed from the stored text and the index**, not just hidden, so they are never shown in snippets or sent to a model (§7.3). Only the count of removed lines is kept (`docs.watermark_lines`), so a wrong match can be investigated. |

### 3.2 Versions

- `TEXT_VERSION`: the extractor and the clean-up rules. Bumping it re-reads files in the
  background (new generation per hash, §4.3); the old text stays searchable until the new
  one replaces it.
- `INDEX_VERSION`: the search schema and analyzers (tokenisation, stemming, boosts).
  Bumping it rebuilds the search index **from the stored page text** — no file is read
  again, so it also works for files that are now online-only.

## 4. Storage

Two stores, each used for what it is good at. Both live per library on this computer
(§4.5) and are **keyed by content hash**, like everything else in Archivist: moving,
renaming or organizing files never invalidates them, and duplicates are indexed once.
Both are disposable — deleting them only means re-reading the files — so backups (D3)
cover the catalog, not the index.

**The index holds content only** (revision 2, I1): text, page labels, outline headings
and, from phase 3, page roles — everything that is a property of the bytes of a file and
therefore never changes for a given hash. Nothing the user or the catalog can change
(title, place, tags, file type, reading status, which item a file belongs to) is copied
into it. Those are looked up in the catalog at query time (§6.1). This is the same rule
the main design adopted for sidecars (C16): one copy of catalog facts.

| Store | Holds | Why |
|---|---|---|
| **Tantivy** search index (`search/`) — an embedded Rust full-text engine (Lucene-style), no server | One document per **page or section**: searchable text (unstemmed and stemmed), heading, and its key `(hash, generation, unit)` | Ranking (BM25), stemming in many languages, typo-tolerant fallback, phrases and proximity, fast at 300k+ pages, compressed postings |
| **SQLite** (`text.sqlite3`) — small | What has been indexed (per hash and generation, versions, outcome), page/section units with labels, locators and compressed page text, the outline, the work queue, purge bookkeeping | Exact, structured data: citations, `read_pages`, outlines and the queue need precise lookups and transactions, not ranking |

Whether two stores are worth it compared with one SQLite FTS5 store is measured in phase
1a (§9) and decided by the owner (§10, Q7). The design below is written for Tantivy; the
places that would get simpler with FTS5 are marked.

### 4.1 SQLite schema

```sql
-- Key/value facts about this index: library id, library root (§4.5),
-- schema version, INDEX_VERSION of the search index currently built.
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;

-- One row per extraction ("generation") of a content hash.
CREATE TABLE docs (
  hash           BLOB NOT NULL,         -- BLAKE3, as in the catalog
  gen            INTEGER NOT NULL,      -- 1, 2, … per hash; never reused
  kind           TEXT NOT NULL,         -- 'pdf' | 'epub' | 'text'
  text_version   INTEGER NOT NULL,
  state          TEXT NOT NULL,         -- 'written'    : in SQLite, not yet searchable
                                        -- 'current'    : the generation search uses
                                        -- 'retired'    : replaced; rows deleted soon
  units          INTEGER NOT NULL,      -- pages or sections
  chars          INTEGER NOT NULL,
  lang           TEXT,                  -- language used for the stemmed field (§4.2)
  watermark_lines INTEGER NOT NULL DEFAULT 0,
  written_at     INTEGER NOT NULL,
  PRIMARY KEY (hash, gen)
) WITHOUT ROWID;
CREATE UNIQUE INDEX docs_one_current ON docs(hash) WHERE state = 'current';

-- Pages (PDF) or sections (EPUB): the unit a search hit and a citation point at.
CREATE TABLE units (
  hash      BLOB NOT NULL,
  gen       INTEGER NOT NULL,
  n         INTEGER NOT NULL,         -- 0-based physical page index / section number
  label     TEXT,                     -- printed page label ("195", "iv") or section title
  spine     INTEGER,                  -- EPUB: spine index; NULL for PDF
  char_from INTEGER,                  -- EPUB: start/end of the section within the
  char_to   INTEGER,                  --   spine document's text (§6.3); NULL for PDF
  heading   TEXT,                     -- outline path: "Chapter 9: Combat › Grappling"
  text      BLOB NOT NULL,            -- cleaned text (§3.1), zstd-compressed
  running   TEXT,                     -- running heads removed from the searchable text
  quality   TEXT NOT NULL DEFAULT 'ok',   -- 'ok' | 'poor'
  needs_ocr INTEGER NOT NULL DEFAULT 0,   -- per page (§3)
  source    TEXT NOT NULL DEFAULT 'native', -- 'native' | 'ocr:<engine>'
  PRIMARY KEY (hash, gen, n),
  FOREIGN KEY (hash, gen) REFERENCES docs ON DELETE CASCADE
) WITHOUT ROWID;

-- Outline / bookmarks for reader navigation and headings.
CREATE TABLE outline (
  hash  BLOB NOT NULL,
  gen   INTEGER NOT NULL,
  pos   INTEGER NOT NULL,
  level INTEGER NOT NULL,
  title TEXT NOT NULL,
  n     INTEGER,                      -- target unit
  PRIMARY KEY (hash, gen, pos),
  FOREIGN KEY (hash, gen) REFERENCES docs ON DELETE CASCADE
) WITHOUT ROWID;

-- Hashes that were tried and gave no text (encrypted, broken, no text layer at all),
-- so they are not retried until TEXT_VERSION changes or the user asks.
CREATE TABLE outcomes (
  hash         BLOB PRIMARY KEY,
  text_version INTEGER NOT NULL,
  result       TEXT NOT NULL,         -- 'failed' | 'no_text' | 'needs_password'
  error        TEXT,
  at           INTEGER NOT NULL
) WITHOUT ROWID;

-- Work queue (resumable). Rebuilt from the catalog on every pass (§5.1), so a lost or
-- stale queue only costs time; it is not the source of truth.
CREATE TABLE queue (
  hash       BLOB PRIMARY KEY,
  priority   INTEGER NOT NULL,
  reason     TEXT NOT NULL,           -- 'new' | 'text_version' | 'retry'
  not_before INTEGER                  -- set after "changed, scan again" (§5.3)
) WITHOUT ROWID;

-- Indexed hashes that no longer have a usable location in the catalog (§4.6).
CREATE TABLE orphans (hash BLOB PRIMARY KEY, since INTEGER NOT NULL) WITHOUT ROWID;
```

Notes:

- There are **no row ids** anywhere a search hit can point (I3). A hit is
  `(hash, gen, n)`; the text it shows is read with exactly that key, so a hit can never
  show another generation's or another book's text.
- Page text is stored once, compressed, in SQLite (the source of truth for snippets,
  citations, `read_pages` and `INDEX_VERSION` rebuilds); Tantivy indexes it **without
  storing the body**. If snippets turn out faster from Tantivy's stored fields, store the
  body there instead — measured in phase 1a.
- There is no passage table in phase 1 (I6). Passages for embeddings (phase 4) are
  derived from the stored page text and keyed by `(hash, gen, n, char_from, char_to)`
  (§7.4).

### 4.2 Tantivy schema

| Field | Type | Options |
|---|---|---|
| `hash` | bytes | **indexed** (raw, untokenised — needed for `delete_term` and for the hash filter of §6.1) and fast |
| `gen` | u64 | fast, stored |
| `n` | u64 | fast, stored |
| `body` | text | indexed with positions; **unstemmed** analyzer (lowercase, NFKC, diacritics folded): exact words and phrases, in every language |
| `body_stem` | text | indexed with positions; **stemmed** analyzer for the language of this document (`docs.lang`, §10 Q8): "grappling" finds "grapple" |
| `heading` | text | indexed, boosted |
| `quality` | u64 | fast (poor pages are down-weighted, §3.1) |
| `page_role` | string (multi) | phase 3: `map`, `stat_block`… (content-derived, so allowed) |

Removed in revision 2 (I1): `passage_id`, `title`, `place`, `tags`, `file_type`. Nothing
in this schema changes when the user edits the catalog, so the index never needs a
catalog change feed.

**Commits**: Tantivy writes in segments; the worker commits per batch of documents
(e.g. every 30 s or 200 documents). What a commit means for each document is defined in
§4.3. One writer at a time, enforced by the index lock (§5.5); any number of readers.

### 4.3 Replacing a document safely (both stores)

A hash is (re)written when it is indexed for the first time, when `TEXT_VERSION` changes,
or when OCR adds text (phase 2). The rule is the same every time. Let *g* be the current
generation (none the first time) and *g′ = g + 1*:

| Step | Store | What happens | If the worker dies right after |
|---|---|---|---|
| 1 | SQLite, one transaction | Insert `docs(hash, g′, state='written')` with its units and outline. Generation *g* is untouched and still current. | Search still shows *g*. On restart the worker finds a `written` generation and continues at step 2 from the stored rows (no file is read again). |
| 2 | Tantivy, in the next batch commit | `delete_term(hash)`, then add one document per unit of *g′*. Tantivy applies a delete only to documents added before it, so the new documents survive and every older one for this hash goes. | Tantivy has *g′*, SQLite still says *g* is current. Search joins hits on `(hash, gen, n)`, finds the `written` rows of *g′* and shows them (correct text). On restart step 2 is simply repeated: the delete removes the documents of the first attempt, so nothing is added twice. |
| 3 | SQLite, one transaction | Mark *g* `retired`, *g′* `current`, remove the queue entry. | Done. |
| 4 | SQLite, later | Delete `retired` generations (on the next pass, after the searcher has reloaded). | Harmless: a searcher opened before step 2 may still return *g* hits; their rows exist until this step, and once they are gone such a hit is dropped instead of showing other text. |

Rules that make this work:

- A search hit is shown only if `(hash, gen, n)` exists in SQLite in state `written` or
  `current`. Hits whose rows are gone are dropped silently (and the next result taken).
- Generation numbers are never reused (the next one is `max(gen) + 1` over all rows,
  including retired ones not yet deleted).
- **Purging** a hash (§4.6) uses the same order: `delete_term(hash)` and commit first,
  then delete its SQLite rows.
- **Tests** kill the worker before and after each of steps 1–3 (and in the middle of a
  Tantivy batch), restart it, and check: every hash has exactly one generation searchable,
  no page is returned twice, and each hit's snippet is the text of its own file.
- With SQLite FTS5 (§10 Q7) steps 1–3 would be one transaction; the generation key would
  still be used, because citations and later embeddings refer to it.

### 4.4 Size

Measured read-only on the `ttrpg-indexer` database (review I9): **318,174 pages, 1.69 GB
of page text** (about **5.3 KB per page**), and a 505 MB FTS5 index (about 30 % of the
text). Its 4.6 GB total comes from storing the text twice.

| | Per page | 14,800 pages (Settings example) | 318,174 pages |
|---|---|---|---|
| Page text, uncompressed | 5.3 KB | 78 MB | 1.69 GB |
| Search index (≈ 30 % of the text, FTS5-like) | 1.6 KB | 24 MB | 0.5 GB |
| **Total, text uncompressed** | ~7 KB | **~100 MB** | **~2.2 GB** |
| Total with zstd-compressed page text (expected; to measure) | | ~50 MB | ~1.1 GB |

- The Settings estimate uses **7 KB per page** (the uncompressed figure, so it is an
  upper bound) until phase 1a has measured both engines with compressed text; then the
  measured figure replaces it. Once a library is being indexed, its own measured bytes
  per page are used.
- The unstemmed plus stemmed fields (§4.2) cost more postings than one field; phase 1a
  measures how much.

### 4.5 Where the index lives

- **Always on this computer**, in the per-user **local** (non-roaming) application data
  folder, never inside the library:

  | Platform | Folder |
  |---|---|
  | Windows | `%LOCALAPPDATA%\Archivist\indexes\<folder>\` |
  | macOS | `~/Library/Caches/Archivist/indexes/<folder>/` |
  | Linux | `$XDG_CACHE_HOME/archivist/indexes/<folder>/` (usually `~/.cache`) |

  Each holds `search/` (Tantivy), `text.sqlite3`, `owner.json` and the index lock
  (§5.5). `indexing.json` (the per-computer switch, §2.1) sits next to `indexes\`.
  With `ARCHIVIST_HOME` set (tests), everything goes under `<home>/indexes/`.
- **Why local, not `%APPDATA%`** (I8): `%APPDATA%` is the roaming folder (where
  `home::dir()` keeps the small settings today); on a roaming profile gigabytes of
  rebuildable text would be copied at every sign-in. The local folder is the documented
  place for per-computer data that may be large. On macOS, the caches folder is the place
  for rebuildable data; if the system ever clears it, the index is rebuilt.
- Why outside the library: library folders stay small and portable; nothing large is
  ever uploaded by a sync client (OneDrive offers no per-folder exclusion an app can
  set); each computer builds its own index, which is rebuildable anyway.
- **Which folder belongs to which library.** The folder is named after the library id.
  `owner.json` records the library id and the library root (absolute, normalised) it was
  built for. On opening a library:

  | Situation | What happens |
  |---|---|
  | Same id, same root | Use the index. |
  | Same id, different root, and the recorded root no longer holds a library with this id | The library was **moved or renamed**: update the root, keep the index. |
  | Same id, different root, and the recorded root still holds a library with this id | The folder was **copied** (two libraries now share an id). The second one gets its own folder `<library id>~<8 hex digits of a hash of its root>`, built from scratch, and Settings says "This library is a copy of *name* at *path*; it has its own search index." |
  | Recorded root not reachable (unplugged drive, network share offline) | Treated as moved. If the drive returns, the next open of that copy finds the root changed and gets its own folder as above. |

  Because the index holds content only (§4), a mistaken share is never wrong for search
  — text for a hash is the same in every copy — it only means one deletion would affect
  both, which the table above avoids in the normal cases.

### 4.6 Cleaning up

**Inside an index (I4).** The catalog never deletes blobs (superseded versions and missing
files stay), so "remove what disappears from the catalog" would never fire. The rule is
based on locations instead, checked on every worker pass (§5.1):

- A hash is **orphaned** when the catalog has no location for it in state `present` or
  `pending` (online-only) — i.e. all its locations are `missing` or `excluded` (the
  `[scan]` rules no longer include them; review C29 keeps those rows and their item's
  decisions, and hides the item), or it was superseded by an edited version. It gets a row
  in `orphans` with the time it was first seen orphaned; if a location comes back (drive
  plugged in again, file restored), the row is removed.
- An orphaned hash is **not searchable** from the moment it is orphaned (§5.1), but its
  text is kept for **30 days** (§10 Q9), so a drive that was unplugged for a week does
  not mean re-reading it.
- After 30 days it is **purged** (Tantivy delete committed first, then SQLite rows, §4.3).
  A citation to purged text still resolves through `supersedes` (§6.4).
- Hashes in `outcomes` that are orphaned are purged the same way.

**Whole indexes, on every platform (in the app):** Settings shows the space used by
search indexes, with **Delete search indexes** (all, or per library); turning indexing
off offers *Keep* or *Delete*; removing a library from Recent, or a library whose folder
no longer exists, offers to delete its index; indexes of libraries not opened for 90 days
are deleted automatically (they are rebuilt if the library is opened again).

**Windows uninstall:**

- **NSIS installer** (the default, per-user): a Tauri NSIS hook (`NSIS_HOOK_POSTUNINSTALL`)
  deletes `%LOCALAPPDATA%\Archivist\indexes\` and `indexing.json` on every real
  uninstall. It must not run during updates (the updater re-runs the installer, not the
  uninstaller; the hook also checks Tauri's update mode). The uninstaller's existing
  "Delete the application data" checkbox is extended to also remove the rest of
  `%APPDATA%\Archivist` (recent libraries, look-up approvals, machine id); without it,
  those settings stay for a reinstall.
- **MSI** (per-machine, admin): a WiX custom action can remove the indexes of the user
  running the uninstall only; other accounts' indexes remain (documented).
- **macOS**: there is no uninstall step to hook (apps are removed by moving them to the
  Bin), so the app cleans up itself (above).

Built with phase 1 (nothing to delete before indexes exist).

## 5. Indexing pipeline

### 5.1 What is eligible, and when the worker runs

The worker runs after each scan, when the switch is turned on, when the library is opened
(including after a restore, which may move the catalog backwards), when the app resumes
from sleep, and when `TEXT_VERSION` or `INDEX_VERSION` changes. Each pass starts by
**reconciling with the catalog** (read-only): which hashes need text, which are orphaned.
Nothing depends on having seen a change happen, so changes made by the CLI, another
computer or a restore while the app was closed are picked up the same way.

| Content state (from the catalog) | Indexed? | Searchable? | Opens |
|---|---|---|---|
| **Present**: at least one location `present` | Yes (queued if no current generation at this `TEXT_VERSION`) | Yes | That file (a present location of that hash) |
| **Online-only**, indexed earlier: only `pending` locations | Kept, never re-read | Yes, marked "online-only" | Offers the usual download with consent |
| **Online-only**, never read (placeholder, no hash) | No (nothing to read without downloading) | No | — ; counted in "N files waiting until they are on this computer" |
| **Missing**: all locations `missing` | Kept 30 days, then purged (§4.6) | No | — |
| **Excluded** by `[scan]` rules (all locations in state `excluded`, C29) | Kept 30 days, then purged; searchable again at once if the rule is removed within that time | No (the item is hidden from lists too) | — |
| **Superseded** by an edited version, no location left | Kept 30 days, then purged | No (the new version is indexed in its own right) | A citation to it opens the newest version (§6.4) |
| Blob with no item (`item_id` NULL) | Not queued | No | — |
| Kind without text (comics, images); encrypted PDFs | No; encrypted ones recorded in `outcomes` as `needs_password` | No | — |

The queue is then: eligible hashes without a current generation at this `TEXT_VERSION`,
minus `outcomes` at this version, minus entries whose `not_before` has not passed.
Priority: books the user opened recently first, then by size (small first, for quick
early results).

### 5.2 Who runs it

- The worker is **core code** (`archivist_core::index::Worker`), not app-shell code, so
  the CLI can do everything the app can (design rule) — `archivist index [--library
  <dir>]` runs a pass in the terminal with progress; `archivist index --status` reports
  coverage.
- In the app, the shell only **schedules** it: starts it on the triggers of §5.1, runs it
  on a background thread at low priority, and pauses it while a scan, Organize or look-up
  runs in the app (pausing is courtesy, not safety: §5.3 makes concurrent changes safe).
- The worker never writes the catalog. It needs only a **read-only library handle**
  (§5.5) plus the index lock. It therefore does not hold or need the library lock, and
  works while another process has the library open.
- At most 1–2 PDFium helper processes; pausable; stops cleanly between documents.
- **Library sessions** (review S13): in the app a worker belongs to one opening of a
  library. Switching or closing the library, a takeover by another computer
  (`Error::TakenOver`, the app closes the library) and installing an update stop it
  before anything else happens, and its progress events carry the session number, so
  the next library's screen never shows them.
- **No renderer, no PDF text**: an app or CLI without the PDFium helper indexes EPUBs
  only; PDFs stay queued (never recorded as failed), exactly as extraction leaves them
  pending, and are indexed once a renderer is there.

### 5.3 Reading a file safely (I2)

A queue entry says "this hash needs text", not "this path holds this hash". The worker
binds the text to verified content. This is the design's acceptance rule for derived
results (`docs/design.md` §4.1, D6.3), which metadata extraction already follows since
the C21 fix (`extract::run` compares size and mtime with the location row before and
after reading and reports "changed since the last scan"); the index adds a re-hash:

1. **Choose a location**: from the catalog, a location of the hash in state `present`,
   with its `size`, `mtime` and `file_key`.
2. **Check before opening**: stat the file (by its `disk_path`). Its size, mtime and file
   key must equal the catalog row, and it must still be on this computer:
   `cloud::ensure_local` right before the helper gets the path (PDF), `cloud::open_local`
   for files read in-process (EPUB). These are the one shared helper every background
   reader uses (C13); they check the placeholder state from metadata only, so the check
   itself never downloads anything. A "not local" answer (`cloud::is_not_local`) means
   skip for now, never a failure: the file is indexed when it is local again.
3. **Extract**: PDFs through the helper's `--text` mode (§3), with the rules thumbnails
   and extraction already follow: a crash records the hash in `outcomes` as `crashed`
   until `TEXT_VERSION` changes; a timeout is not a crash (a slow disk or a busy machine
   is as likely as the file), so nothing is recorded, a `.slow` mark gives the next try
   4 × the limit, and it is never made permanent. EPUBs in-process (the reader's archive
   code and limits), inside the `<hash>.attempt` guard with suspects retried alone
   (C28), and holding their memory from the process-wide byte budget
   (`extract::BUDGET`, shared with extraction, covers and the reader).
4. **Check after extracting**: stat again (size, mtime, file key unchanged) and **re-hash
   the file** with BLAKE3; the hash must equal the queued hash. Re-hashing costs about
   0.1 s per 100 MB, small next to extraction, and it catches a replacement that kept
   size and mtime (sync clients set mtime from the server).
5. **On any mismatch**: discard the extracted text, set `not_before` on the queue entry
   ("changed — waits for the next scan") and move on. The next scan updates the catalog,
   and the next pass queues whatever the file now holds under its own hash. Another
   present location of the same hash may be tried first.
6. **Only then write** (§4.3).

### 5.4 Writing

Per document, the three steps of §4.3. A document becomes searchable when the Tantivy
batch containing it is committed; search never sees half a book, and a crash redoes at
most one batch, from stored rows where they exist.

### 5.5 Who can open the library and the index at the same time (I5)

Today every CLI command takes the exclusive library lock
(`archivist-cli/src/main.rs`, `open_library`), so `archivist search` would fail exactly
while the app is open. Revision 2 adds:

- **A read-only library handle** in the core (`Library::open_read_only`): reads
  `library.toml`, opens the catalog with the existing `Catalog::open_readonly` (no
  migrations; WAL lets it read while the app writes), takes **no lock and writes no
  stamp**, never creates a catalog (an absent catalog is an error, see C24), never takes
  a snapshot. It cannot write by construction (no `&mut` catalog API). If the catalog is
  at another schema version it says "open this library in the app (or with a writing
  command) first".
- **Commands on the read-only handle**: `search`, `page`, `index --status`, `index`
  (the worker writes only the index, §5.2) and, in phase 4, `mcp`. All other commands keep
  the library lock.
- **The index lock**: `indexes/<folder>/write.lock`, an exclusive OS file lock (same
  mechanism as `.archivist/lock`). Whoever holds it is the only index writer; the app's
  worker and `archivist index` take turns ("the app is indexing this library; try again
  later or close the app"). Search needs no lock: any number of readers, in any process.
- Readers in other processes see new results after their next reload (Tantivy reloads on
  commit; SQLite WAL readers see committed transactions).
- **To verify in phase 1a**: a Tantivy reader in one process (CLI) while the app commits
  and merges segments in another, on Windows (deleting a segment file another process has
  memory-mapped fails on Windows; Tantivy must retry the clean-up later rather than
  fail).

## 6. Search engine (no AI)

### 6.1 Filters come from the catalog (I1)

Every search runs in two steps:

1. **Catalog, read-only**: turn the filters (place incl. descendants, tags, file type,
   reading status, item status) and the eligibility rules of §5.1 into the set of
   **content hashes** to search, with each hash's item. Without filters, it is every
   searchable hash. Even for a 300k-page library this is a few thousand hashes (one per
   file), and it is computed with the catalog's existing indexes.
2. **Index**: the user's query **restricted to those hashes** (a term-set filter on the
   indexed `hash` field), so filtering happens inside the search and nothing eligible is
   cut off by a limit applied before filtering.

With FTS5, step 2 would be a join on the attached catalog instead of a hash list.

### 6.2 Ranking, grouping and the result limit (I6)

- **Search documents are pages (PDF) and sections (EPUB)**, not overlapping windows: a
  match is counted once, and "all words must match" means all words on the same page.
  (Words split across a page break are not found together; accepted for phase 1 and
  counted in the evaluation.)
- **Tantivy BM25** over `body` and `body_stem` with a boost for `heading` and for exact
  (unstemmed) matches over stemmed ones; poor-quality pages down-weighted; phrase queries
  via positions on `body`; fuzzy matching (edit distance 1) only as a fallback when a
  term finds nothing ("Did you mean…"), so exact terms always rank first.
- The user's text is parsed by Archivist into a query (never passed through raw), so the
  syntax in §2.2 is all the user needs.
- **The limit counts books**: the UI asks for 50 books with up to 3 pages each. The
  search fetches the best *K* pages (K = 200), groups them by item (via the hash → item
  map from step 1), collapses exact duplicates (same hash) and, from phase 3, variants of
  one product; if fewer than 50 books are filled and more hits exist, it fetches the next
  *K* (doubling) until 50 books are filled or the hits are exhausted. One book with 400
  matching pages therefore cannot push the others off the list. "More in this book" runs
  the same query restricted to that book's hashes.
- **Snippets**: from the stored page text (§4.1), the best window of ~300 characters
  around the matched terms, found by re-tokenising that one page with the same analyzer.
- The CLI and later the AI tools use the same search function (§7.1).

### 6.3 Locators

| | Inside the index | In a citation |
|---|---|---|
| PDF | `(hash, gen, n)`, `n` = physical page index | full hash + physical page index; page label carried alongside for display |
| EPUB | `(hash, gen, n)`, `n` = section number | full hash + **spine index + character offset** into that spine document's text (`units.spine`, `units.char_from`) |

- Section numbers are internal: they change when the splitting rule changes, so they
  never appear in citations. A spine index and a character offset into the spine
  document's text do not depend on how Archivist splits sections.
- The character offset is measured in the spine document's **text content** in document
  order (the same text foliate's search walks), not in Archivist's cleaned text; the
  extractor records both while cleaning so it can report the original offset.
- No PDFium character index, no EPUB CFI is generated in Rust (I7): mapping normalised
  offsets onto PDFium positions or foliate's DOM is fragile.

### 6.4 Opening a hit or a citation (I7)

- **An exact-file reader entry point**: a new shell command opens content by hash and
  position (`reader_open_content(hash, at)`), choosing a present location *of that hash*
  — not the item's preferred file, as the current `reader::open(uid)` does
  (`app/src-tauri/src/reader.rs`, `choose`). A hit in a supplement opens the supplement.
- **Highlighting by searching the page**: the reader opens at the page (PDF) or at the
  spine document and offset (EPUB), then searches **that page's own text** for the
  matched words and highlights what it finds — PDF: PDFium's text search on that page
  (`FPDFText_FindStart`) in the render helper; EPUB: foliate's search within the current
  section. If nothing is found (normalisation differences), the page still opens and the
  snippet is shown in a small banner.
- **If the hash is not here**: online-only → offer download with consent; orphaned or
  purged → follow `supersedes` in the catalog to the newest version that is present and
  open the same page index there, with a note "Opened the newer version of this file;
  the page may have moved." If there is none, say the file is missing.
- **Citations use the full hash** in their machine form (§7.1); the UI may show a short
  prefix, but a short prefix is never used to look something up.
- **Opening a hit leaves reading progress alone** (decided by the owner, 2026-11-23):
  looking something up is not reading. The item's reading status and saved position are
  not changed by opening a hit or a citation, nor by paging around in that reader
  session; only opening the book normally (from its detail or the library) does.

## 7. How AI models would use it (later phases)

The index is a **retrieval layer**: it returns *evidence with citations*, never answers.
A model answers questions by searching it, reading the pages it needs, and citing them —
exactly ttrpg-indexer's contract with Codex, with Archivist's consent model on top.
Owner decision: AI access (MCP) is deferred; this section records the constraints so
phase 1 does not block it.

### 7.1 Retrieval API (one contract, three front doors)

Implemented once in `archivist-core` (`index::retrieval`), on the read-only library
handle (§5.5), exposed as:

- **CLI JSON** (`archivist search … --json`, `archivist page <citation> --json`) — like
  `ttrpg-index`, usable by Claude Code/Codex in a terminal today. Works while the app is
  open.
- **Local MCP server** (`archivist mcp --library <dir>`, stdio, read-only) — any MCP
  client gets the tools below. **Off until enabled on this computer** for that library
  (stored with the per-computer settings like look-up approvals, D1 — never in
  `library.toml`). Local only.
- **In-app "Ask"** (phase 4) — the app itself runs the loop with a model the user has
  allowed (existing look-up consent, D1).

Tools/commands:

| Tool | Returns |
|---|---|
| `library_overview()` | library type, systems/editions (hierarchy), tag groups, counts, whether indexing is complete |
| `search_pages(query, filters?, limit?)` | ranked pages: citation, book title, place, page label, heading, snippet, score |
| `read_pages(book, pages)` | full text of up to N pages (bounded, e.g. 10 pages / 40k chars per call) |
| `book_outline(book)` | outline with page labels |
| `find_books(filters)` | books by place/tags/type/title with ids |

**Citations** are stable and content-based: `b3:<full 64-hex hash>#p=196` (PDF physical
page index; page label carried alongside) or `b3:<full hash>#spine=4&char=1830` (EPUB).
They survive moves, renames and re-splitting. In the app a citation is a link that opens
the reader at that place (§6.4); outside the app it resolves to the current file path via
the CLI.

### 7.2 The answer loop

1. The model receives the question and `library_overview()` (so it knows which systems
   and editions exist and can scope searches — e.g. never mix D&D 3.5 and 5e unless
   asked to compare).
2. It calls `search_pages` one or more times (rephrasing, splitting comparisons into
   per-edition searches).
3. It reads the most relevant pages with `read_pages` for context beyond the snippet.
4. It answers **only from what it read**, with citations; if the evidence is thin it says
   so. Archivist renders citations as clickable page links and can show the pages used.

### 7.3 Privacy, consent and untrusted text

- **What can and cannot be enforced** (I12). The per-call bound on `read_pages` limits
  one call, not a session: an external agent can call it in a loop and read a whole book.
  Archivist cannot control what that agent then sends to its model provider. The settings
  say so plainly when the MCP server is enabled. The MCP server additionally keeps a
  per-session page budget (§10 Q10). The CLI has no budget: anyone who can run it can
  read the files themselves.
- **Book text is untrusted input.** A PDF can contain text written to instruct a model.
  Tool results are returned as quoted content, labelled as text from a file, never as
  instructions; the in-app Ask loop gives the model **no tools with side effects** (only
  the read-only tools above).
- Storefront watermarks (buyer's name, order number) are removed at extraction (§3.1), so
  they are never part of what a model reads.
- In-app Ask uses only models allowed on this computer (D1); before the first question
  it shows exactly what is sent: the question plus the pages the model asks to read —
  never whole files. A per-question limit caps how many pages can be sent.
- Local models (Ollama, LM Studio) work through the existing OpenAI-compatible look-up
  kind, so fully offline answering is possible.

### 7.4 Getting better answers (phases 3–4)

- **Query expansion** with a TTRPG vocabulary (ttrpg-indexer's thesaurus: grapple =
  grappling = wrestle; AC = armour class), fusing per-term rankings (reciprocal rank
  fusion) — still no embeddings.
- **Page roles** (stat block, map, handout, table, character sheet, rules) as filters
  the model can use ("monster stat blocks for ice dragons").
- **Optional semantic search**: passages of ~1,500 characters are **derived from the
  stored page text** (allowed to span a page break, recording both pages), keyed by
  `(hash, gen, first page, char_from, last page, char_to)`, embedded (a local model via
  ONNX, or a provider with consent) and stored with `sqlite-vec` in `text.sqlite3`.
  Tantivy has no vector search. Hybrid ranking = BM25 page results + vector nearest
  neighbours, fused with reciprocal rank fusion. Because page text is stored, adding
  embeddings needs no re-reading of files. (LanceDB, which does full-text and vectors in
  one store, was considered; it is heavier and less mature as an embedded Rust
  dependency.)

## 8. What we take from ttrpg-indexer — and what we don't

Take: page-level units and citations; `needs_ocr` thresholds and OCR acceptance rules
(phase 2); page-role regexes (phase 3); version/variant parsing (print-friendly, low-ink,
v1.2) for grouping (phase 3); the thesaurus and RRF (phase 3/4); the evaluation set
(recall@k on a list of known questions → pages) — **moved into phase 1** (§9).

Don't take: path-keyed identity (we key by content hash); Docker/Tesseract OCR (use the
OS's own OCR: Windows.Media.Ocr, macOS Vision); one big database shared across libraries
and mixed with the catalog (a per-library index on this computer, separate from the
catalog; whether it is Tantivy or FTS5 is measured, §9); storing the text twice;
web-research queue (look-ups + review already cover it). Optional one-off: import its
~1,000 OCR'd PDFs' text by SHA-256 (compute SHA-256 only for PDFs during that import) —
saves hours of OCR.

## 9. Phases

| Phase | Scope |
|---|---|
| **1a. First milestone and measurement** | See below. |
| **1b. Index + search** | Per-computer switch with estimate and the one-time prompt; full clean-up rules (§3.1); EPUB sections; background worker in the app (scheduling, pause, progress); "Inside books" search with catalog filters and book-counted limits; reader highlights; PDF outline in the reader; CLI `search`/`page --json`/`index`; clean-up (§4.6) and uninstall hook; evaluation set run in CI on a small public corpus. |
| 2. OCR | OS OCR for pages flagged `needs_ocr`; optional import of ttrpg-indexer OCR text. |
| 3. Structure | Page roles and "Jump to" (maps, handouts, stat blocks, tables); variant grouping; thesaurus expansion. |
| 4. AI | Local MCP server; in-app Ask with citations; optional embeddings. |

**Phase 1a — the first milestone** (I13). Small, end to end, and the part OCR,
embeddings and AI citations will depend on:

1. Prerequisites in the core: the read-only library handle (§5.5) and the verified read
   (§5.3); the helper's `--text` mode (§3); `archivist index` and `archivist search` in
   the CLI; the exact-file reader entry point (§6.4). PDF only.
2. **Acceptance test**: index one rulebook and one of its supplements (two files of one
   item). Search a phrase that appears only in the supplement; the hit opens the
   **supplement** at the right page with the phrase highlighted. Then repeat the same
   check after each of:
   - renaming and moving both files (no re-reading; same hit);
   - a tag edit and a hierarchy rename **from the CLI** while the app is closed (the
     filter follows at once; no index change);
   - replacing the supplement's content (old text gone from results, new text found, no
     duplicate pages; the file swapped between scan and indexing is refused, §5.3);
   - an interrupted re-index (worker killed before and after each step of §4.3);
   - running `archivist search` while the app has the library open;
   - the supplement evicted to the cloud after the scan (it is skipped, never
     downloaded, and indexed once it is local again).
   As D6.3 asks, the replacement is tested at both points: between scan and indexing
   and between queueing and running.
3. **Scale** (D6.4): the search command gets a case in the shell's large-library test
   (`a_large_library_answers_quickly`, 4,000 items) with its own time budget, and runs
   outside the app's state lock like the other list queries.
4. **Measurement and engine decision** (I10): build both a Tantivy index (schema of
   §4.2) and an SQLite FTS5 external-content index (unstemmed + Porter/Snowball
   tokenizer) over the **318k-page `ttrpg-indexer` corpus text**, page text zstd-
   compressed in both cases, and record:

   | Criterion | Target |
   |---|---|
   | On-disk size (index + compressed text) | ≤ 1.5 GB for 318k pages |
   | Build time from extracted text | ≤ 20 min for 318k pages on the owner's PC |
   | Query latency, p95, 2–3 word query, with a 3,000-hash filter, warm | ≤ 100 ms |
   | Phrase query latency, p95 | ≤ 200 ms |
   | Evaluation set recall@10 (≥ 50 known questions → pages) | the better engine; a gap ≥ 5 points decides on its own |
   | Stemming for the languages in the owner's libraries (at least English, German) | must be available |
   | Typo fallback ("grappel" → "grapple") | available, or a workable substitute |
   | Concurrent reader in another process on Windows (§5.5) | works |

   The result and a recommendation go to the owner (§10, Q7). Until then Tantivy remains
   the working assumption; nothing is switched silently. The measured bytes per page and
   pages per minute become the Settings estimate (§4.4).

## 10. Decisions and open questions

Decided (owner, 2026-11-22):

1. **Never on automatically**; a one-time prompt after the first scan for libraries with a
   lot of text (TTRPG, Books, or text-heavy by file count/pages) — §2.1.
2. **Index location**: always on this computer, in AppData, never in the library folder;
   deleted by the Windows uninstaller and cleanable from Settings — §4.5, §4.6.
   *Revision 2 (I8)*: the folder is the local, non-roaming part of AppData,
   `%LOCALAPPDATA%\Archivist\indexes` (macOS: the caches folder), instead of
   `%APPDATA%`; same intent ("on this computer"). **Confirmed by the owner** (Q11).
3. **"Inside books" is a scope switch** in the existing search box — §2.2.
4. **Estimates from PDF info** (page counts already read), multiplied by measured bytes
   per page (§4.4), refined once indexing runs — §2.1.
5. **Stemming per book** (revised, Q8 option b): an unstemmed field for every book, plus
   a stemmed field in the book's own language (its `Language` tag, else the library's
   dominant language, else English). With SQLite FTS5 (if chosen, Q7) only English is
   stemmed for now; other languages get exact-word search.
6. **Text of missing, excluded or superseded files is kept 30 days**, then purged, with
   "Delete unused text now" in Settings (Q9 option b).
7. **Index folder**: `%LOCALAPPDATA%\Archivist\indexes` on Windows, the caches folder on
   macOS (Q11).
- Also decided: **Tantivy for full text + a small SQLite store for exact data** — kept as
  the working assumption; confirmed or revised after the phase 1a measurement (Q7).
- Also decided: **AI access (MCP) deferred** until phase 4 is planned (Q6, Q10 set aside
  by the owner for now).

Open questions:

6. AI access (phase 4): one MCP server per library or one listing all enabled libraries —
   deferred until phase 4 is planned.

Added in revision 2:

7. **Search engine after measurement (I10).** Options: (a) Tantivy + SQLite as designed —
   better multi-language stemming, typo fallback and compression, at the cost of two
   stores and the write order of §4.3; (b) SQLite FTS5 in `text.sqlite3` — one store,
   one transaction per document, plain joins to the attached catalog, but stemming beyond
   English needs a Snowball tokenizer extension and the typo fallback needs a vocabulary
   table (`fts5vocab` + edit distance). **Recommendation**: decide on the phase 1a table
   (§9). Choose FTS5 if it meets every other target; otherwise keep Tantivy. The rest of
   this design (content-only index, generations, verified reads, locators) applies to both.
   **Owner (2026-11-22): with SQLite FTS5, English-only stemming is acceptable for now**
   (FTS5's built-in `porter` tokenizer; no Snowball extension). Books in other languages
   get exact-word search only (the unstemmed field) until a later version adds more
   stemmers. So multi-language stemming is *not* a criterion that rules FTS5 out in the
   phase 1a comparison.
   **Decided (owner, 2026-11-22, after the measurement in `tools/index-bench/RESULTS.md`):
   SQLite FTS5**, behind a small `SearchEngine` trait so Tantivy can replace it later.
   The trait covers only the search engine (add a document's units, remove a hash, search
   a parsed query with an optional hash filter, size, rebuild); the text store, queue,
   generations and outcomes stay in SQLite for any engine. Queries are parsed into
   Archivist's own query tree and each engine compiles it, so no engine syntax leaks out.
   The FTS5 engine joins the text store's transaction; a Tantivy engine would follow the
   write order of §4.3 (a failed commit is a failed batch, redone) and reload readers on
   a timer (the measurement's Windows finding). One conformance test suite runs against
   every engine. Text is NFKC-normalised before indexing (§3.1), which also covers the
   ligatures FTS5's `unicode61` does not fold.
8. **Stemming per library or per book (I11).** — *Decided: (b), see decision 5.* Stemming one language per library is
   wrong for mixed libraries (an English TTRPG library with German translations).
   Options: (a) per library, as decided; (b) an unstemmed field always, plus a stemmed
   field whose language is chosen **per book** — the book's `Language` tag, else the
   library's dominant language, else English; (c) per-page language detection.
   **Recommendation: (b)**. It keeps decision 5 as the default, exact words always work in
   every language, and only books with a different `Language` tag differ. Changing a
   book's language tag later re-analyses that book from stored text (no file read).
   Overhead of (b) vs (a): with Tantivy essentially none — each book is still stemmed once
   (same index size and indexing time); a search runs one sub-query per language present
   in the library (usually 1–3, milliseconds). With FTS5 per-book stemming would need one
   table per language; per the owner's decision under Q7, FTS5 stems **English only**, so
   there (b) reduces to: English books stemmed, all others exact-word.
9. **Retention of orphaned text (I4).** — *Decided: 30 days, see decision 6.* How long the text of missing, excluded or
   superseded content is kept before purging: (a) purge at once; (b) 30 days;
   (c) until the user deletes it. **Recommendation: (b) 30 days**, with "Delete unused
   text now" in Settings — a drive unplugged for a while does not cost a re-read, and the
   index does not grow with every updated PDF.
10. **Page budget for AI access (I12, phase 4).** — *Set aside until phase 4.* Options: (a) only the per-call bound
    and an honest statement that an agent can read everything over many calls; (b) also a
    per-MCP-session budget (e.g. 200 pages, adjustable in Settings, the agent told when it
    is used up). **Recommendation: (b)** for MCP and in-app Ask, plus the statement; the
    CLI stays unbudgeted (it has file access anyway). Deferred with phase 4.
11. **Confirm the local folder (I8).** — *Decided: as recommended, see decision 7.* `%LOCALAPPDATA%\Archivist\indexes` on Windows and
    `~/Library/Caches/Archivist/indexes` on macOS (the system may clear caches under disk
    pressure; the index is then rebuilt). Alternative on macOS: `~/Library/Application
    Support/Archivist/indexes`, never cleared by the system but included in backups.
    **Recommendation**: the local/caches folders as written in §4.5.
