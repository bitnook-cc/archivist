# Archivist — Desktop Rewrite Design

Status: draft · Branch: `tauri-rewrite` · Supersedes the Python/FastAPI "Library Desk" prototype

## 1. Goals

Archivist turns any folder into a **library**: a self-contained collection that knows what
it holds, how its contents relate, and where each file belongs.

1. **Create a library in a folder.** The folder gets a config file and a catalog; the
   library stays portable (move/copy/sync the folder and everything comes along).
2. **Analyze contents.** Extract signals from paths, filenames, and embedded metadata.
3. **Build a tag ontology.** Propose typed, hierarchical tags (e.g. *D&D → 5e*) that the
   user reviews and corrects.
4. **Organize by schema.** Each library type defines a hierarchy and a path template;
   Archivist plans moves, previews them, and applies them safely with undo.

Platforms: **macOS and Windows** first-class. Linux is "should build", not a target.

### Non-goals (v1)

- Reading ebooks/comics in-app (open in the system default app; preview first page only).
- Format conversion, OPDS server, multi-user/sync service, web deployment.
- Editing file contents (metadata is written to the catalog/sidecars, never into files).

## 2. Architecture

```
library-desk/                  (repo: bitnook-cc/archivist)
├─ Cargo.toml                  Rust workspace
├─ crates/
│  ├─ archivist-core/          all domain logic, no UI, no Tauri dependency
│  └─ archivist-cli/           thin CLI over core (dev/test/scripting)
├─ app/
│  ├─ src/                     React + TypeScript (Vite)
│  └─ src-tauri/               Tauri 2 shell: commands → core, events → UI
├─ presets/                    built-in library types (comics.toml, ttrpg.toml, …)
├─ docs/
└─ legacy/                     the Python prototype, kept for reference until parity
```

**Rule:** `archivist-core` is UI-agnostic. Everything the app can do, the CLI can do.
This keeps the core testable without a window and leaves the door open for native UIs later.

### Core modules

| Module      | Responsibility |
|-------------|----------------|
| `library`   | create/open/close a library, `library.toml` parsing, locking |
| `catalog`   | SQLite schema, migrations, queries (rusqlite) |
| `scan`      | walk the tree, hash, detect add/remove/rename, incremental rescans |
| `extract`   | per-format metadata extractors (see §6.1) |
| `ontology`  | node types, nodes, aliases, merge/split, inference |
| `schema`    | levels + path templates, rendering, name sanitizing |
| `plan`      | compute a filing plan (list of moves) from assignments + template |
| `journal`   | apply/undo/resume plans crash-safely |
| `thumbs`    | cover extraction and cache |
| `providers` | `TagProvider` trait, built-in/command/LLM providers, result cache (§7) |

### Key crates

`rusqlite` (bundled, FTS5), `serde` + `toml`, `walkdir`/`ignore`, `blake3` (hashing),
`zip` (CBZ/EPUB), `quick-xml` (OPF, ComicInfo), `lopdf` or `pdfium-render` (PDF info +
first-page render), `image`, `thiserror`, `tracing`, `uuid`, `rayon` (parallel hashing),
`notify` (inbox watcher), `reqwest` (providers), `keyring` (provider secrets).

### Tauri boundary

- **Commands** (request/response): `library_create`, `library_open`, `items_query`,
  `item_get`, `ontology_get`, `ontology_edit`, `analysis_start`, `plan_build`,
  `plan_apply`, `plan_undo`, …
- **Events** (core → UI): scan/analysis progress, plan apply progress, filesystem changes.
- Long operations run on a background thread pool and are **cancellable**.
- Types shared with TS via `specta`/`tauri-specta` so the frontend gets generated bindings.
- File access is done only in Rust; the webview never gets filesystem access.

## 3. Library on disk

```
MyComics/
├─ .archivist/
│  ├─ library.toml        human-readable config + schema (source of truth for settings)
│  ├─ catalog.sqlite3     items, files, ontology, assignments, FTS index
│  ├─ journal/            one file per plan; written before any move
│  ├─ thumbs/             cover cache keyed by content hash (disposable)
│  └─ lock                held while the library is open (prevents two writers)
├─ Marvel/…
└─ _Inbox/                optional drop folder for new files
```

Decisions:

- **Not a zip.** SQLite needs random access; a zipped DB would be rewritten on every
  change and conflict constantly under sync tools. A zip is used only for
  **export/backup** (`.archivist-backup`).
- **Paths in the catalog are relative** to the library root, stored with `/` separators,
  NFC-normalized.
- **The catalog is rebuildable.** Optional per-item sidecars (`.archivist.json` next to
  the item's files, or a per-folder file) hold the user's decisions (assignments, tags,
  reading status), keyed by content hash. If the DB is lost or conflicted, a rescan reconstructs it. Default:
  **on** when the library lives in a known sync folder (Dropbox/OneDrive/iCloud), off
  otherwise.
- **Nested libraries:** a scan stops at any subfolder containing `.archivist/`.
- **Ignored paths:** `.archivist/`, dotfiles, OS junk (`Thumbs.db`, `.DS_Store`), plus
  user globs in `library.toml`.

### `library.toml`

```toml
format = 1
id     = "8f1c…"          # uuid, stable across moves
name   = "My Comics"
type   = "comics"         # preset id; schema below may override it

[schema]
levels   = ["publisher", "series"]          # node types forming the folder hierarchy
item     = "volume"                         # what a leaf item is called in the UI
template = "{publisher}/{series}/{series} v{volume:02} ({year}).{ext}"
fallback = "_Unsorted/{original_path}"      # where items with missing levels go

[filing]
mode      = "move"        # "move" | "catalog-only" (never touch files)
inbox     = "_Inbox"
sidecars  = "auto"        # "on" | "off" | "auto"

[scan]
extensions = ["cbz", "cbr", "cb7", "pdf", "epub"]
ignore     = ["**/Scans in progress/**"]

[providers]                  # tag providers (§7), run in this order; empty = fully offline
enabled = ["metron", "llm-local"]

[providers.llm-local]
kind     = "llm"
endpoint = "http://localhost:11434/v1"   # any OpenAI-compatible API
model    = "qwen2.5:14b"
send     = { text_chars = 4000, page_image = false }

[providers.my-script]
kind    = "command"
command = ["python", "tools/tag.py"]      # TagRequest on stdin, TagResponse on stdout
```

## 4. Data model

Four concepts: **ontology nodes** (the tag tree), **items** (the things you collect),
**blobs** (file contents, identified by hash), and **locations** (where a blob currently
sits on disk).

### 4.1 Content addressing

Every file is identified by the **BLAKE3 hash of its contents**, which is the primary key
of the `blobs` table. Paths are only a mutable property of a blob.

Consequences (all intended):

- **Renames and moves are free.** A file that moved outside the app is still the same blob;
  the rescan just updates its location. No device/inode heuristics needed for identity.
- **Duplicates are structural.** Two paths with the same hash are two locations of one
  blob; the "Duplicates" view is a `GROUP BY hash HAVING count > 1`.
- **Everything derived from content is cached by hash:** extracted metadata, text
  excerpts, thumbnails (`thumbs/<hash>.webp`), and provider results (§7). Re-analysis of an
  unchanged file costs nothing, even after it moved or the catalog was rebuilt.
- **Sidecars and the journal reference hashes,** so a rebuilt catalog re-attaches user
  decisions to the right content regardless of path.
- **Filing verification is exact:** before and after each move, the blob's hash is checked.

Costs and mitigations:

- **Hashing is I/O-bound.** BLAKE3 runs at several GB/s per core (memory-mapped, multithreaded
  via `rayon`), so disk speed is the limit. A **stat cache** on `locations`
  (`size`, `mtime`, `file_key`) means a file is only rehashed when its stat changes.
  First scan of a large library shows progress and is resumable; items appear as they hash.
- **Content changes create a new blob.** If a file at a known path changes (e.g. another
  app rewrote PDF metadata), the scan sees a new hash at the old path and records a
  **supersedes** link from the new blob to the old, carrying over the item assignment.
  The user sees it as "file updated", not "new file".
- **Cloud placeholders** (iCloud/OneDrive files-on-demand) cannot be hashed without
  downloading. They are recorded as `pending` locations and hashed when available.

Hash encoding: 32 raw bytes in SQLite (`BLOB`, `WITHOUT ROWID` tables); shown in the UI,
CLI, sidecars and provider requests as `b3:` + lowercase hex (shortenable to a unique prefix,
like git).

Implementation notes (M1), deviations from the sketch below:

- `locations.mtime` is nanoseconds since the Unix epoch. `file_key` is `dev:inode` on
  Unix and not yet set on Windows (that needs `GetFileInformationByHandle`).
- There are extra indexes (`items(title COLLATE NOCASE, id)` for keyset pagination, and
  `locations(state)`, `blobs(supersedes)`, plus one per remaining foreign key) and a
  `meta(key, value)` table. Migrations are tracked with `PRAGMA user_version`.
- Ignore globs that contain `/` match the whole relative path. Globs without `/` match
  any file or folder name, as in `.gitignore`. Matching is case-insensitive.
- A placeholder is always recorded as `pending` (checked before the stat cache, since a
  dehydrated file keeps its stat); if its stat still matches the cached hash, the hash
  is kept, because its identity is already known. (Changed in M3: pending files are
  never moved by filing.)
- Locations keep the NFC `path` as their key and, in `disk_path`, the on-disk spelling
  when it differs (NTFS does not equate NFC and NFD names). Every file access (extract,
  filing) uses the disk spelling; two NFC-equal names in one folder are reported.
- A scan whose root cannot be read fails instead of marking everything missing; when
  more than half of the known files (and at least 20) vanish at once, none is marked
  missing and the report sets `suspicious_vanish` (`Library::scan_confirm_missing`
  marks them after the user confirms). File keys are compared by inode only (device
  numbers change on remount). Files are hashed by streaming (no mmap) and discarded
  if their size or mtime changed while reading. A changed file whose old content is
  still present elsewhere (copy, then edit) becomes a new item instead of superseding;
  a superseding blob takes over the `preferred` flag. Hard links (same file key) are
  not duplicates.
- A cancelled scan keeps the batches it already committed and skips marking files as
  missing.

```sql
-- Ontology ------------------------------------------------------------
CREATE TABLE node_types (
  id          TEXT PRIMARY KEY,          -- "publisher", "series", "system", "genre"
  label       TEXT NOT NULL,
  parent_type TEXT REFERENCES node_types, -- series must sit under a publisher
  hierarchical INTEGER NOT NULL           -- 1 = part of the schema levels, 0 = free tag
);
CREATE TABLE nodes (
  id        INTEGER PRIMARY KEY,
  type_id   TEXT NOT NULL REFERENCES node_types,
  parent_id INTEGER REFERENCES nodes,
  name      TEXT NOT NULL,                -- canonical display name
  sort_name TEXT NOT NULL,
  status    TEXT NOT NULL DEFAULT 'confirmed', -- 'proposed' | 'confirmed'
  UNIQUE(type_id, parent_id, name)
);
CREATE TABLE node_aliases (                -- "DnD", "Dungeons & Dragons" → D&D
  node_id INTEGER NOT NULL REFERENCES nodes ON DELETE CASCADE,
  alias   TEXT NOT NULL,                   -- normalized (casefold + NFKC + strip punct.)
  PRIMARY KEY(alias, node_id)
);

-- Items -----------------------------------------------------------------
CREATE TABLE items (
  id        INTEGER PRIMARY KEY,
  uid       TEXT NOT NULL UNIQUE,          -- stable id, also written to sidecars
  title     TEXT NOT NULL,
  leaf_node INTEGER REFERENCES nodes,      -- deepest hierarchy node (series / product parent)
  fields    TEXT NOT NULL DEFAULT '{}',    -- JSON: volume, year, issue, isbn, category…
  reading   TEXT NOT NULL DEFAULT 'unmarked',
  status    TEXT NOT NULL DEFAULT 'inbox'  -- 'inbox' | 'proposed' | 'accepted' | 'filed'
);
CREATE TABLE item_tags (                    -- free (non-hierarchical) tags
  item_id INTEGER NOT NULL REFERENCES items ON DELETE CASCADE,
  node_id INTEGER NOT NULL REFERENCES nodes,
  PRIMARY KEY(item_id, node_id)
);
CREATE INDEX item_tags_node ON item_tags(node_id);

-- Content (primary identity) --------------------------------------------
CREATE TABLE blobs (
  hash       BLOB PRIMARY KEY,             -- BLAKE3, 32 bytes
  size       INTEGER NOT NULL,
  media_type TEXT NOT NULL,                -- sniffed from content, not the extension
  item_id    INTEGER REFERENCES items ON DELETE SET NULL,
  role       TEXT NOT NULL DEFAULT 'main', -- 'main' | 'alt-format' | 'supplement' | 'extra'
  preferred  INTEGER NOT NULL DEFAULT 0,
  supersedes BLOB REFERENCES blobs,        -- previous content of the same file (§4.1)
  first_seen INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX blobs_item ON blobs(item_id);
CREATE UNIQUE INDEX blobs_one_preferred ON blobs(item_id) WHERE preferred = 1;

-- Where content lives right now (a cache of the filesystem) -------------
CREATE TABLE locations (
  path     TEXT PRIMARY KEY,               -- relative, '/'-separated, NFC
  hash     BLOB REFERENCES blobs,          -- NULL while pending (placeholder / not yet hashed)
  size     INTEGER NOT NULL,               -- stat cache: rehash only if these change
  mtime    INTEGER NOT NULL,
  file_key TEXT,                           -- inode (mac) / file index (win), rename hint only
  state    TEXT NOT NULL DEFAULT 'present' -- 'present' | 'pending' | 'missing'
) WITHOUT ROWID;
CREATE INDEX locations_hash ON locations(hash);

-- Evidence (why we think what we think) ---------------------------------
CREATE TABLE signals (
  hash    BLOB NOT NULL REFERENCES blobs ON DELETE CASCADE,
  source  TEXT NOT NULL,                   -- 'path' | 'filename' | 'comicinfo' | 'opf' | 'pdfinfo' | 'provider:<id>' | 'user'
  key     TEXT NOT NULL,                   -- 'series', 'publisher', 'volume', 'system'…
  value   TEXT NOT NULL,
  confidence REAL NOT NULL
);
CREATE INDEX signals_hash ON signals(hash);
-- content-derived signals (embedded metadata) are cached forever by hash;
-- path/filename signals are recomputed when a blob's location changes.

-- Search ----------------------------------------------------------------
CREATE VIRTUAL TABLE items_fts USING fts5(title, path_text, tags_text,
  tokenize = 'unicode61 remove_diacritics 2');
```

The provider cache table is defined in §7.3.

Lessons carried from the prototype review: index every foreign key, never correlate a
subquery over `files` per row, paginate every list (keyset pagination), use FTS5 with
Unicode folding for search.

## 5. Schemas and presets

A **preset** is a TOML file defining node types, levels, template, extractor hints, and
seed ontology (known publishers, game systems with editions). Presets ship in `presets/`
and are copied into `library.toml` on creation so a library never depends on the app
version's preset.

| Preset  | Levels (folders)                        | Item     | Template |
|---------|-----------------------------------------|----------|----------|
| Comics  | publisher › series                      | volume   | `{publisher}/{series}/{series} v{volume:02}.{ext}` |
| TTRPG   | system › edition? › category › product  | file set | `{system}/{edition?}/{category}/{product}/{file}` |
| Books   | author › series?                        | book     | `{author}/{series?}/{series_index?} - {title}.{ext}` |
| Custom  | user-defined                            | user     | user-defined |

TTRPG note: the **product** is the item; its files (main PDF, maps, handouts, VTT assets)
are the item's files with roles, placed under the product folder keeping their names.

### Templates

- `{field}`, `{field:02}` (zero-pad), `{field?}` (optional; drops the segment and its
  adjacent separator when empty), `{ext}`, `{file}` (original filename), `{original_path}`.
- Rendered names pass through a **sanitizer** that is the union of Windows and macOS rules:
  no `<>:"/\|?*`, no control chars, no trailing dot/space, no reserved names (`CON`,
  `NUL`, `COM1`…), max 200 bytes per component, NFC.
- **Collision rule:** two items rendering to the same path is a plan error shown to the
  user, never an overwrite. Case-only differences count as collisions (both target OSes
  are case-insensitive by default).

## 6. Analysis pipeline

```
scan → extract signals → resolve to nodes → propose ontology → user review → assign items → plan
```

### 6.1 Signal extraction (offline, always on)

| Source        | Gives |
|---------------|-------|
| Folder path   | existing hierarchy (each folder level mapped to schema levels by depth or by match) |
| Filename      | volume/issue (`v03`, `#12`, `Vol. 3`), year `(2019)`, edition markers (`5e`, `2nd Ed`), scan-group noise to strip |
| ComicInfo.xml (CBZ/CB7) | series, volume, number, publisher, year, writer |
| EPUB OPF      | title, author, series (calibre:series / belongs-to-collection), ISBN, publisher |
| PDF info      | title, author, subject, keywords, page count, producer |
| Content hash  | identity, duplicates, cache key for all derived data (§4.1) |

Each signal is stored with a confidence. Embedded metadata > curated folder path >
filename parsing.

### 6.2 Resolution and ontology proposal

1. Normalize values (casefold, NFKC, strip punctuation/articles) and match against
   existing nodes + aliases.
2. Unmatched values cluster into **proposed nodes** (fuzzy match: token-set similarity
   + edit distance, threshold per node type). "Dungeons and Dragons 5e" and "D&D 5E"
   should land in one cluster → one system node + one edition node.
3. Parent constraints are enforced: an edition proposal must attach to a system.
4. Seed ontology from the preset (known systems/editions/publishers) boosts matches.
   Seeds stay invisible until used (see §6.5).

### 6.3 Optional enrichment (tag providers, off by default)

Online databases (Metron, ComicVine, Open Library, Google Books), LLMs and custom scripts
all plug in through one generic interface (file in, tags out), described in §7. Their
tags are stored as signals and resolved exactly like the built-in ones above.

### 6.4 Review (the important UX step)

- **Ontology review:** proposed nodes listed per type with example items; actions:
  confirm, rename, merge into…, move under…, mark as alias, reject.
- **Item review:** grouped by confidence. High-confidence items can be accepted in bulk;
  low-confidence items stay in the inbox with their best guess pre-filled.
- Every user correction becomes a strong signal (and an alias where relevant) so
  re-analysis converges instead of repeating mistakes.
- Tags from providers land in the **same review queue** as rule-based ones, labelled with
  their source.

### 6.5 Implementation notes (M2)

What `archivist analyze` / `Library::analyze` actually does (modules `extract`,
`ontology`, `analyze`, `review` in `archivist-core`):

- **Catalog v2 migration.** `suggestions(item_id PK, leaf_node, fields JSON, confidence,
  reasons JSON, created)`: one pending suggestion per item; the suggested path is the
  ancestor chain of `leaf_node` (so merging/rejecting nodes re-points or drops
  suggestions with plain SQL). `extract_state(hash, content_ver, path_key)` records which
  extractors ran. `node_rejections(type_id, alias)` remembers rejected names.
  `items.grouping` (`auto` | `user`) and `items.assigned_by` (`accept` | `user`). New item
  status `accepted` (placed in the hierarchy, not yet filed; M3 sets `filed`).
- **Extraction.** Content signals (`comicinfo`, `opf`, `pdfinfo`) are extracted once per
  hash and `CONTENT_VERSION`, in parallel, best-effort (errors and panics → no signals +
  a `tracing::debug!` line, listed in the report). PDFs go through `lopdf` with page
  content streams dropped while loading; files > 500 MB are skipped; encrypted files
  without an empty password yield nothing. CBR/CB7 are not read yet. Path signals (`dir`)
  and filename signals (`cleaned`, `series`, `volume`, `issue`, `year`, `edition`,
  `edition_prefix`, `category`, `product_code`, `tag`) are recomputed when the blob's
  first present path (or `PATH_VERSION`) changes.
- **Levels.** Node levels are the schema levels minus a last level equal to
  `schema.item` (TTRPG `product` is the item title, stored as field `product`). A level
  written `{level?}` in the template is optional; the TTRPG template is now
  `{system}/{edition?}/{category}/{product}/{file}` so edition-less games skip it.
  Parent constraints allow skipping optional levels (a category may sit under a system).
- **Seed vocabulary** (`[[seed.<type>]]` in presets, with `aliases` and child lists such
  as `edition = [...]`) is read from the built-in preset at analysis time, not copied
  into `library.toml`. It is matching vocabulary only: a seed entry becomes a
  `proposed` node (with its aliases) the first time an item is suggested under it, so
  the visible ontology never shows unused seeds. Top-level seeds of a deeper type
  (TTRPG `category`) are templates that can appear under any parent.
- **Matching.** Values are normalized (NFKD, accents and case folded, `&` → `and`,
  apostrophes dropped, punctuation → spaces, leading "The" stripped); editions match
  by canonical key (`5th Edition` = `5E` = `5e`). Known names are *spotted* inside file
  names, folder names, bracket tags and PDF titles (longest alias wins; one-word aliases
  only at a segment start, on acronym-like words or when ≥ 7 letters). Distinct seeded
  edition aliases (`PF2e`, `SR5`, `Cyberpunk RED`) imply their system. Unmatched values
  are matched fuzzily (normalized Levenshtein, word order ignored; ≥ 0.88, categories
  ≥ 0.86, editions exact only) and otherwise become new proposed nodes, so later items
  cluster onto them. Since M3, names whose number tokens differ, whose word counts
  differ, or with a differing word that is not itself a near match (≥ 0.75) are never
  fuzzy matches ("Black Hunter 939" ≠ "439", "Spider-Woman" ≠ "Spider-Man"), and a level
  matched only fuzzily is capped at 0.7, so such items are never bulk-accepted. File
  names whose last ` - ` segment ends with an issue number take the whole name before
  it as the series ("Wolverine - Origins 001"); a series that is only a first segment
  is reported at confidence 0.5. TTRPG product folders gather only files directly in
  them and in subfolders without documents of their own (or named like `Maps/`).
- **Folders.** Each folder name is spotted against the vocabulary; a folder right below
  a recognized one is taken as the next level (`Marvel/Daredevil`); a folder matching
  the item's series is the series. Library-wide statistics map folder depth → level when
  ≥ 30% of the folders at that depth are recognized, so partially organized libraries
  work and flat ones (`Downloads/`, junk names) add no evidence.
- **Scoring.** Per level, candidates are grouped by target; sources combine as a
  noisy-or (best confidence per source), a match to a known node adds a bonus, and a
  competing target lowers the result (half as much when it only comes from weaker
  sources: user > ComicInfo/OPF > folders > file names > PDF info). Missing optional
  levels with known children cost 0.5; a missing required level caps the item at 0.3.
  Overall confidence = 0.7·min + 0.3·mean over levels. When a level has no evidence, a
  deeper value that matches exactly one known node anywhere supplies its ancestor (a
  flat `Saga v03.cbz` → Image, because `Image/Saga` exists). Items are resolved
  strongest evidence first. Suggestions ≥ 0.8 (`HIGH_CONFIDENCE`) are bulk-acceptable.
- **Grouping.** TTRPG products: a folder holding a PDF named like the folder (and no
  other standalone documents), or a single PDF next to `Maps/`, `Handouts/`…, becomes
  one item (PDF `main`, the rest `extra`); in one folder, `X - Maps.zip` /
  `X - Player Handouts.pdf` join `X.pdf`. Other presets: same folder + same cleaned name
  + different extension → `alt-format`. Only `auto`-grouped undecided items are joined;
  nothing is split automatically.
- **Review API** (`Catalog`): `suggestions_list(filter, cursor, limit)` (keyset by
  confidence desc), `suggestion_get`, `suggestion_accept`, `accept_all(min)`,
  `suggestion_reject` (stores a `user` signal `rejected_path`; since M3 that exact path
  is never suggested again — the item stays in the inbox until new evidence leads
  elsewhere), `item_assign(uid, leaf, fields)` / `Library::item_assign_path`
  (user correction: `user` signals plus the extracted raw values as aliases of the
  chosen nodes unless a confirmed node owns them; confirmed nodes win alias ties),
  `item_join`, `item_split`. Ontology: `node_create/rename/merge/move/confirm/reject`,
  `alias_add`, `node_find`, `node_resolve_path`, `ontology_tree` (counts of assigned and
  suggested items per subtree), `ontology_rev` (bumped on every change). Renaming,
  moving or merging into a node confirms it; the old name stays an alias. Re-analysis
  skips accepted/user-assigned/filed items and prunes proposed nodes nothing uses.
- **Measured:** the comics fixture (34 items, flat + organized + ComicInfo) and the
  TTRPG fixture (48 items) in `tests/analyze.rs` get every confident expectation right
  (29/29, 43/43) with all ambiguous items below 0.8; 20k items analyze in ~3.5 s
  (release, synthetic files).


## 7. Tag providers

Anything beyond built-in extraction (online databases, LLMs, custom scripts) plugs in
through **one generic interface: a file goes in, tags come out.** Providers produce
*signals*, never decisions; their output flows through the normal resolution (§6.2)
and review (§6.4) steps like any other evidence.

### 7.1 Interface

```rust
trait TagProvider {
    fn id(&self) -> &str;                      // "metron", "openlibrary", "llm-local", …
    fn version(&self) -> &str;                 // bump to invalidate cached results
    fn accepts(&self, media_type: &str) -> bool;
    fn tag(&self, req: &TagRequest) -> Result<TagResponse>;
}
```

```jsonc
// TagRequest
{
  "hash": "b3:9f2c…",
  "path": "/abs/path/to/file.pdf",            // read-only access
  "media_type": "application/pdf",
  "library": {
    "type": "ttrpg",
    "levels": ["system", "edition", "category", "product"],
    "known": { "system": ["D&D", "Pathfinder"], "edition": ["5e", "2e"] }  // optional hint, pruned
  },
  "signals": [ { "key": "title", "value": "Player's Handbook", "source": "pdfinfo" } ]
}

// TagResponse
{
  "tags": [
    { "type": "system",   "value": "D&D",             "confidence": 0.95 },
    { "type": "edition",  "value": "5e", "parent": "D&D", "confidence": 0.9 },
    { "type": "category", "value": "Core Rulebook",   "confidence": 0.8 },
    { "type": "genre",    "value": "Fantasy",         "confidence": 0.7 }
  ],
  "fields": { "product": "Player's Handbook", "year": "2014" }   // optional
}
```

Tags whose `type` is a schema level feed the hierarchy; other types become free tags.
Values are matched against existing nodes and aliases; unknown values become *proposed*
nodes in review. Each tag is stored as a signal with `source = provider:<id>`.

### 7.2 Provider kinds

| Kind | How it runs | Examples |
|------|-------------|----------|
| **Built-in** | Rust implementation in `archivist-core` | Metron/ComicVine (comics), Open Library/Google Books (books) |
| **Command** | any executable; `TagRequest` JSON on stdin, `TagResponse` JSON on stdout, timeout + exit code | user scripts, a Python classifier, a wrapper around any LLM CLI |
| **LLM (HTTP)** | one built-in provider that sends extracted text (+ optional first-page image) and a prompt template to an **OpenAI-compatible** endpoint, asking for `TagResponse` as JSON | Ollama, LM Studio, OpenAI, OpenRouter, Claude via an OpenAI-compatible gateway |

The command kind is the escape hatch that makes *any* model or tool usable without
Archivist knowing about it. The built-in LLM provider is a convenience for the common case.
Its output is validated against the `TagResponse` schema; invalid JSON is retried once and
then reported as a provider error.

### 7.3 Running providers

- **When:** per library, providers run on new inbox files, on "Re-tag" for a selection,
  or as part of Analyze. Order and enablement are set in `library.toml`.
- **Caching:** results are cached by `(hash, provider id, provider version)`. Content
  addressing means a moved, renamed or duplicate file never triggers a second call, and a
  rebuilt catalog keeps its cache if `provider_cache` is preserved.
- **Limits:** concurrency limit and timeout per provider; failures never block a scan.
- **Secrets:** API keys live in the OS keychain (macOS Keychain, Windows Credential
  Manager), referenced by name from app settings, never stored in `library.toml`.
- **Privacy:** providers are off until enabled per library; the settings screen states
  what each provider receives (path, extracted text length, page image yes/no).

```sql
CREATE TABLE provider_cache (
  hash     BLOB NOT NULL,
  provider TEXT NOT NULL,
  version  TEXT NOT NULL,
  response TEXT NOT NULL,                    -- TagResponse JSON
  created  INTEGER NOT NULL,
  PRIMARY KEY(hash, provider, version)
) WITHOUT ROWID;
```

## 8. Filing: plan → preview → apply → undo

1. **Plan:** for every assigned item render target paths; produce a list of moves plus
   folder creations/removals. Report collisions and unsafe names as blocking errors.
2. **Preview:** tree diff (before/after) in the UI; user can exclude items.
3. **Apply:**
   - Write the plan to `journal/<plan-id>.json` and fsync **before** touching files.
   - For each move: verify the source's content hash (stat cache first, rehash if stat
     changed),
     move with **no-replace** semantics (`renamex_np(RENAME_EXCL)` on macOS,
     `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING` on Windows), update the catalog
     row, mark the journal entry done.
   - Cross-volume moves (rare: inbox on another drive) = copy → verify hash of the copy
     → delete source.
   - Remove folders left empty, only within the library.
4. **Undo:** replay the journal in reverse with the same no-replace checks.
5. **Resume:** on open, any journal not marked complete is offered for resume or rollback.

`filing.mode = "catalog-only"` skips steps 3–5 entirely: the hierarchy exists only in
the app (a "virtual view").

Windows specifics: use `\\?\` long paths internally; handle files locked by other
processes (retry, then skip with a clear error). macOS: respect iCloud placeholders
(`.icloud` files are never moved until downloaded).

### 8.1 Implementation notes (M3)

Modules `schema` (templates, sanitizer), `plan`, `journal`, `filing` (apply, undo,
resume, rollback; `filing::fsops` for the platform file operations) and `sidecar` in
`archivist-core`; `Library::{plan, apply, undo, last_undoable, pending_journals,
journal_resume, journal_rollback, history_list, rebuild_from_sidecars, save_config}`.

- **Templates.** `{field}`, `{field:02}`, `{field?}`, `{field:02?}`, `{{`/`}}`. Values:
  node names by level type id, then item fields (strings, numbers, arrays joined with
  `, `), then the item title for `title` and the product level. An empty optional field
  drops itself, the literal characters glued to it (`v` in ` v{volume?}`, the brackets
  of `({year?})`) and one adjacent separator run (preferably the one before it); a
  folder that renders empty disappears. A missing required field sends the whole item
  to the fallback template. `{file}` is the path relative to the item's common folder
  (so TTRPG `Maps/` subfolders survive) or the file name for single-file items;
  `{original_path}` drops the fallback's own literal prefix so `_Unsorted/…` stays put.
  The books preset template is now `{author}/{series?}/{series_index?} - {title}.{ext}`.
- **Sanitizer** (per component): NFC; control chars removed; `:` → ` -`; `<>"/\|?*` →
  `_`; whitespace collapsed; leading dots/spaces removed (a leading dot would hide the
  file and the scanner skips dotfiles); trailing dots/spaces removed; Windows device
  names (`CON`, `NUL`, `COM1`–`9`, `LPT1`–`9`, also `COM¹²³`, with any extension) get a
  `_` after the base name; at most 200 bytes, cut on a char boundary keeping an
  extension of ≤ 16 bytes; never empty (`_`).
- **Plan.** Scope: all `accepted` and `filed` items (filed ones so a changed template
  re-files them; in-place files are `unchanged`), or given uids. Per blob one present
  location: one already at its target, else the first path; other copies are
  `duplicates` (left in place). Pending (cloud) and missing files are `skipped` and the
  item is not `complete` (it is not marked filed). Collisions compare paths
  case-insensitively after NFC (`schema::path_key`): two moves to one target, a target
  that stays occupied by an unchanged/duplicate file, or a target that exists on disk
  and is not moved away block the items involved (iterated to a fixed point); the rest
  proceeds. `new_folders` lists folders to create. Moves are sorted by target; plans
  are deterministic apart from `id` (`YYYYMMDD-HHMMSS-<random>`) and `created`.
  `Plan::without_items` removes items the user excluded in the preview.
- **Apply.** Steps are ordered so a move never targets a path another move still has
  to vacate; case-only renames and cycles go through a temporary name
  (`.archivist-<id>-<n>.tmp` in the source folder). The journal
  (`.archivist/journal/<id>.json`: entries `pending|done|failed|undone`, items with
  their previous status, removed folders, `seq` for ordering) is written via temp file
  + fsync + rename + directory fsync before the first move, and flushed every 32
  entries and at the end. Per entry: the source must exist and match the catalog stat
  (else a rehash must equal the expected hash), the target must not exist; the rename
  is no-replace (`renamex_np(RENAME_EXCL)` on macOS with a checked-rename fallback on
  filesystems without it, `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING` on Windows,
  `link`+`unlink` elsewhere); `EXDEV`/`ERROR_NOT_SAME_DEVICE` → copy to `<to>.archivist-part`,
  fsync, BLAKE3-verify, rename into place, delete the source. Windows sharing/lock
  violations are retried 3× (100/250/500 ms), then the entry fails with a plain message.
  The catalog row (path, stat, `disk_path`) and the item's search text are updated in
  the same step. A failed second half of a temp move puts the file back. Items whose
  entries all succeeded (and that were complete) become `filed`. Then sidecars are
  rewritten for touched folders, and folders left empty are removed (never the root or
  `.archivist/`; `.DS_Store`, `Thumbs.db`, `desktop.ini`… do not keep a folder alive and
  are deleted with it). Cancel stops after the current move (never between the halves
  of a temp move); the journal stays `applying`. Apply refuses while another journal
  is pending. Long paths use `\\?\` / `\\?\UNC\` for the Win32 calls.
- **Undo** reverses `done` entries newest first with the same checks; items whose
  entries were all reversed get their previous status back. If some entry cannot be
  reversed (its original path is taken, the file changed), the journal stays `complete`
  so undo can be retried; otherwise it becomes `undone`.
- **Resume / rollback.** `Library::open` logs pending journals; `pending_journals()`
  lists them. Both first *reconcile*: an entry whose file is already at its destination
  (and verifies) is recorded as done, which covers a crash between the rename and the
  journal flush. `journal_resume` finishes the interrupted operation; `journal_rollback`
  reverses it (an interrupted undo is rolled back by re-applying). Crash-injection tests
  (`filing::tests`, a `cfg(test)` hook aborting right after the N-th rename, before the
  catalog and journal record it) check that both leave disk and catalog consistent.
- **History:** `history_list()` reads the journals: id, created, finished, state,
  moved/failed counts, undone flag and a summary ("Moved 132 files into 14 folders",
  "Filed 12 items (catalog only)").
- **Catalog-only mode** renders the same plan (for the virtual view) but the journal
  has no entries: apply only marks items filed, undo restores their status.
- **Sidecars.** When `filing.sidecars` is `on`, or `auto` and a path component of the
  root is `Dropbox`, `OneDrive`(` - …`), `iCloud Drive` or `Mobile Documents`, a
  `.archivist.json` (`{format, items: [{uid, title, hashes, path: [{type, name}],
  fields, reading, tags}]}`) is kept in each folder holding filed items' main files
  (removed when none is left). The first completed scan of a catalog runs
  `rebuild_from_sidecars`: content is matched by hash, split items are joined, the uid,
  title, fields, reading status, path (nodes created confirmed) and tags restored, and
  the item marked `filed` (`ScanReport::restored`). Items already decided are untouched.
- **Config.** `[filing]` (`mode`, `inbox`, `sidecars`; serde defaults, so old files
  parse). `Library::save_config` validates templates and globs, keeps id/format, merges
  the values into the existing TOML with `toml_edit` (unchanged values keep their
  formatting; comments and unknown tables such as `[providers]` survive), writes
  atomically and re-syncs node types.
- **Browser queries (for the app).** `items_query` returns per-row file count, size,
  `added`, `has_duplicates`, `has_missing`, the breadcrumb (assigned path, else the
  suggested one, `path_suggested`), fields and suggestion confidence, computed set-wise
  in one statement plus one recursive query for all breadcrumbs of the page. Filter:
  `list` = `all | inbox (inbox+proposed) | unsorted (no leaf) | duplicates | missing`,
  combined with `text`, `status` and `node` (descendants and tags). Sorts: `title`
  (natural key in `items.sort_title`: case/accents folded, numbers zero-padded to 10
  digits), `added` (newest first), `size` (largest first); all keyset-paginated with
  `ItemCursor { key, id }`; `items_count(filter)`. `item_get` adds signals, free tags
  and the suggestion with reasons; `location_get(path)`. The FTS table gained a
  `title_alt` column with squashed punctuated words (`X-Men` → `xmen`). Catalog v3 adds
  `sort_title`, `locations.disk_path`, `item_redirects` (uids of items joined into
  others resolve to the survivor) and a partial unique index on top-level node names.
  `Catalog::open_readonly` opens a query connection without migrations; catalogs on
  UNC paths use the rollback journal instead of WAL (`Library::location_warning`).
- **Unsafe code:** the workspace lint is `deny` (was `forbid`) so the two FFI calls in
  `filing/fsops.rs` can be allowed locally.

## 9. UI (React + TypeScript)

Stack: Vite, React, TanStack Query (over Tauri commands), TanStack Virtual (large
grids/lists), Radix primitives + a small design system, Zustand for UI state.

Screens:

1. **Welcome:** create library (pick folder → pick preset → name), open recent.
2. **Library:** left sidebar = ontology tree (by level) + free tags + smart lists
   (Inbox, Unsorted, Duplicates, Missing); main = virtualized cover grid / table toggle;
   right = item inspector (fields, files, signals "why", reading status).
3. **Analyze:** progress, then ontology review and item review (§6.4).
4. **Plan:** before/after tree diff, errors, apply, with progress and cancel.
5. **History:** applied plans with undo.
6. **Settings:** schema editor with live template preview, tag providers (enable, order,
   test on a sample file), ignore rules.

Platform polish: native menus and shortcuts, drag files in from Finder/Explorer,
"Reveal in Finder/Explorer", open in default app, Quick Look (macOS) on space.

## 10. Distribution

- Tauri bundler: `.dmg` (universal binary, signed + notarized) and `.msi`/NSIS (signed).
- Auto-update via Tauri updater plugin (GitHub Releases).
- CI: GitHub Actions matrix `macos-latest` + `windows-latest`: `cargo test`,
  `cargo clippy -D warnings`, `cargo fmt --check`, `npm run typecheck`, `npm test`, bundle.

## 11. Migration from the prototype

A `library-desk` library (`library.sqlite3` at the root) is detected on open and offered
for import: tag types → node types, tags → nodes (hierarchy from `edition_tags.position`),
editions → items, files → blobs + locations (hashed during import), reading status kept. The old file is left untouched.
The Python code moves to `legacy/` and is deleted once the import is verified.

## 12. Milestones

| # | Milestone | Done when |
|---|-----------|-----------|
| M0 | Workspace scaffold | Cargo workspace, Tauri app opens a window, CI green on mac + win |
| M1 | Core: library + catalog + scan | CLI `archivist init/scan/ls` on a 20k-file test library; rescan with a warm stat cache in seconds; renames/duplicates detected by hash |
| M2 | Extractors + ontology inference | CLI `archivist analyze` proposes a sane ontology for comics + TTRPG fixture sets |
| M3 | Plan / apply / undo | CLI `archivist plan/apply/undo`; crash-injection tests pass on both OSes |
| M4 | App: library browser | open library, browse ontology tree, virtualized grid, inspector, search |
| M5 | App: analyze + review + plan | full create → analyze → review → file → undo flow in the UI |
| M6 | Polish + release | thumbnails, import from prototype, signed builds, updater |
| M7 | Tag providers | `TagProvider` trait, command + LLM (OpenAI-compatible) providers, Metron/Open Library, cache |

## 13. Open questions

1. **Default filing mode:** physical moves (proposed default) vs catalog-only.
2. **LLM providers:** is an OpenAI-compatible endpoint plus the command kind enough, or
   is a native Anthropic/Gemini adapter wanted too?
3. **Sync folders:** will libraries commonly live in Dropbox/OneDrive/iCloud? Decides
   whether sidecars default to on.
4. **CBR/RAR support:** RAR extraction needs `unrar` (license constraints); read-only
   support only, or convert-to-CBZ as an explicit action?
5. **Item granularity for comics:** volume (TPB) only, or also single issues?
6. **Name:** "Archivist" (repo) vs "Library Desk" (prototype) for the shipped app.
