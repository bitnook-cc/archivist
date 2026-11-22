# Review findings — design and implementation

> A second review of merged `main` (2026-11-22, `b3327d1`) starts at
> "Second review" further down. It holds the open work; everything before it is ticked.

> **Resolved; Library Desk import later removed (no backwards compatibility for 1.0).**

Reviewed 2026-11-21 on branch `tauri-rewrite`. Every finding below was checked against
commit **`bca5821`**; line numbers refer to that commit, and function names are given so
references survive edits.

## How to use this file

- Each finding has an ID (`C` core, `S` Tauri shell, `F` frontend, `D` design), a
  severity, and how it was verified:
  - **Reproduced** — I ran it against the built code and saw the wrong result.
  - **Read** — established by reading the code; not executed.
  - **Reported** — found by a second reviewer; I confirmed the cited lines but did not
    run it.
- "Done when" is what the re-review will check. Please add a regression test for every
  **Reproduced** finding; the repro is written so it can be turned into one.
- Findings marked **Decided** (C6, C16, D1–D4) record a decision Martin took on 2026-11-21.
  Implement what the finding says under "Decision"; do not substitute another option.
  D5 is documentation fixes.
- Tick the box when a finding is fixed and name the commit, or write why it was declined.

## Scope

Reviewed in full: `docs/design.md`, `crates/archivist-core` and `crates/archivist-cli` as
of M2, `app/src-tauri`, `app/src`, presets, CI.

**Not reviewed yet:** the code that landed while the review was running.

- `2c68e60` (M3): `plan.rs`, `filing/`, `journal.rs`, `schema.rs`, `sidecar.rs`, the
  rewritten `catalog/query.rs`, and the additions to `library.rs`. This is the code that
  moves user files, so it gets a full pass in the re-review.
- `341cd15` (M5): the new shell files `review.rs`, `detail.rs`, `clues.rs` were read only
  as far as needed to re-check the findings below.

Build state at `bca5821`: `cargo test` passes for core, CLI and the app crate;
`cargo fmt --check` and `cargo clippy -D warnings` are clean on core and CLI;
`npx tsc --noEmit` is clean.

## Index

| ID | Severity | Finding | Verified |
|----|----------|---------|----------|
| C1 | High | A rejected node name can never be used again; second assign fails with a raw SQLite error | Reproduced |
| C2 | High | Re-running analysis changes results and lifts its own unreviewed guesses over the bulk-accept threshold | Reproduced |
| C3 | Medium | Analysis marks every item `proposed`, including ones it could not place | Reproduced |
| C4 | Medium | `assign "D&D/5e/Adventures"` creates a category named `5e` | Reproduced |
| C5 | Medium | Narrowing `extensions` or adding an ignore glob marks excluded files `missing` | Reproduced |
| C6 | Medium | One manual correction re-routes every similar item at bulk-accept confidence | Reproduced, **Decided** |
| C7 | Medium | Name normalisation strips all combining marks; distinct Japanese and Indic names collide | Reproduced |
| C8 | Medium | Search does not cover the assigned hierarchy | Reproduced |
| C9 | Medium | Files added later to an accepted product become separate items | Reproduced |
| C10 | Medium | PDF extraction loads whole files on every core at once | Read |
| C11 | Low | `Library::find` does not handle relative paths | Reproduced |
| C12 | Low | Renamed or moved files are fully re-read | Reproduced |
| C13 | Low | macOS dataless placeholders are not detected | Read |
| C14 | Low | All zero-length files become one item | Reproduced |
| C15 | Low | The catalog's `library_id` is never compared with `library.toml` | Read |
| C16 | Medium | Sidecars are not necessary and are dropped from v1 | **Decided** |
| S1 | High | A failed open, create or settings reopen closes the open library and the UI keeps showing it | Read |
| S2 | High | Open and Reveal refuse valid files (50-candidate search; NFD names on Windows) | Read |
| S3 | Medium | Scan and analysis errors, and `suspicious_vanish`, never reach the user | Read |
| S4 | Medium | The state mutex is held while joining the scan and analysis thread | Read |
| S5 | Medium | A panic on the scan thread leaves the library "scanning" forever | Read |
| S6 | Medium | Scan lifecycle: double start, missed first events, no status command | Reported |
| S7 | Medium | Plan, apply, undo and history are still stubs although core M3 exists | Read |
| S8 | Medium | Provider settings report "saved" and are discarded | Read |
| S9 | Low | `library_create` and `library_open` accept any path from the webview | Read |
| S10 | Low | The recent list permanently forgets libraries on unplugged drives | Read |
| S11 | Low | CSP lacks the IPC and Windows asset origins | Reported |
| S12 | Low | Weak spots in `tests/ipc.rs` | Reported |
| F1 | High | Window-level Enter and Space handlers fire through open menus; Enter can bulk-accept | Read |
| F2 | Medium | Optimistic accept loses its rollback when accepts overlap | Read |
| F3 | Medium | Items without a suggestion cannot be given a new place from the UI | Reported |
| F4 | Medium | The query cache is not scoped per library | Read |
| F5 | Medium | The Organize dialog's lock can be bypassed; no recovery after a failed apply | Reported |
| F6 | Low | The mock backend and demo data ship in the production bundle | Read |
| F7 | Low | Scroll position carries across views and searches | Reported |
| F8 | Low | No frontend tests or lint | Read |
| F9 | Low | Smaller frontend defects | Reported |
| D1 | High | Providers configured in `library.toml` are a code-execution and key-leak path | **Decided**: per-machine consent |
| D2 | High | The sync story: per-machine lock, live SQLite in a synced folder | **Decided**: warn + machine stamp |
| D3 | Medium | "The catalog is rebuildable" is only partly true | **Decided**: catalog backups, no sidecars |
| D4 | Low | One blob can belong to only one item | **Decided**: accept and document |
| D5 | Low | Places where the document contradicts itself or the code | Doc fix |

## Already fixed since the first pass

Listed so the re-review has a baseline. All re-tested at `bca5821`.

- A scan whose root could not be listed marked every file missing. It now fails, and a
  mass vanish needs confirmation.
- Analysis collapsed a whole game folder into one item. Product folders now gather only
  their own files and document-free subfolders.
- Duplicate top-level nodes could be inserted. Catalog v3 adds a partial unique index
  (the logic bug behind it remains, see C1).
- Files with decomposed (NFD) names could not be read on NTFS. Core now keeps
  `locations.disk_path` (the shell does not use it yet, see S2).
- Hashing used `mmap`, which can crash on files truncated by a sync client. It now
  streams.
- `{file}` flattened product subfolders and duplicate locations collided in a plan. Both
  are specified in §8.1 now.

---

## Core

### C1 — A rejected node name can never be used again (High, Reproduced)

- [x] Fixed in: `eae8539`

**Where:** `Vocab::match_text` (`analyze/vocab.rs:409`), `resolve_user_path`
(`analyze/mod.rs:559`), `Catalog::node_reject` (`ontology/mod.rs:507`).

**What happens:** `match_text` returns `Match::Rejected` before it looks for an existing
child. `resolve_user_path` treats anything that is not an exact match as "create", so a
second assignment under a once-rejected name tries to insert the node again and fails on
the v3 unique index with `catalog error: UNIQUE constraint failed: nodes.type_id,
nodes.name`. Rejections are stored as `(type_id, alias)` with no parent and there is no
way to remove one.

**Repro:**
```rust
// ttrpg library containing a.pdf and b.pdf, scanned
let id = lib.catalog_mut().node_create("system", None, "Foo", "proposed")?;
lib.catalog_mut().node_reject(id)?;
lib.item_assign_path(&uid_a, &["Foo", "Core Rules", "A"], Map::new())?; // ok
lib.item_assign_path(&uid_b, &["Foo", "Core Rules", "B"], Map::new())?; // Err: UNIQUE constraint failed
```
Second effect, same cause: in a comics library with `Marvel/Annual/Annual v01.cbz` and
`DC/Annual/Annual v01.cbz`, rejecting `Marvel/Annual` drops the DC suggestions from 0.946
to 0.915, because the text match for "Annual" is now blocked under every publisher.

**Fix direction:**
- Look up existing children before consulting rejections; a rejection should only stop
  analysis from creating a *new proposed* node.
- An explicit user action (`node_create`, `item_assign_path`) on a rejected name clears
  the rejection.
- Scope rejections by parent (new migration; do not edit V2).
- Map constraint failures from node inserts to `Error::Conflict` with a plain message.

**Done when:** the repro passes; rejecting `X` under parent A leaves `X` under parent B
untouched (same confidence before and after); a user can re-create a rejected name.

### C2 — Re-running analysis changes results and inflates confidence (High, Reproduced)

- [x] Fixed in: `eae8539`

**Where:** `analyze()` builds all evidence (`analyze/mod.rs:229`) before resolving
(`analyze/mod.rs:265`); `Option_::score` counts any node already in the catalog as known
(`analyze/resolve.rs:103`).

**What happens:** nodes proposed during a run are not available as folder evidence to
other items in the same run, and on the next run a node that analysis itself proposed
earns the known-node bonus. Two runs with nothing changed in between give different
answers, and the second one is "confident".

**Repro:** ttrpg library with
`Kingdoms of Ash/Kingdoms of Ash - Core Rulebook.pdf`,
`Kingdoms of Ash/Adventures/Lost Mine.pdf`,
`Kingdoms of Ash/Bestiary/Monsters of Ash.pdf`. Scan, then analyze twice.

| Item | First run | Second run |
|------|-----------|------------|
| Core Rulebook | 0.557, product "Kingdoms of Ash" | 0.897, product "Core Rulebook" |
| Lost Mine | 0, no path | 0.917, Kingdoms of Ash › Adventures |
| Monsters of Ash | 0, no path | 0.946, Kingdoms of Ash › Bestiaries |

The app analyzes after every scan (`ScanJob::work`, `app/src-tauri/src/state.rs:274`), so
a plain rescan lifts unreviewed guesses over `HIGH_CONFIDENCE` (0.8), where "accept all"
takes them.

**Fix direction:**
- A node that is only `proposed` should not earn `KNOWN_BONUS` because it exists in the
  catalog. Confirmed and seeded nodes should; agreement between several items in the same
  run may.
- Make one run reach its fixed point: rebuild evidence for items whose folders match
  nodes created in this run, or iterate until no new nodes appear.

**Done when:** a test analyzes this fixture twice and gets identical paths, fields and
confidences, and no item crosses 0.8 without a confirmed or seeded node on its path.
`reanalysis_is_stable_and_cached` (`tests/analyze.rs:421`) passes today only because its
fixture does not have this shape.

### C3 — Analysis marks every item `proposed` (Medium, Reproduced)

- [x] Fixed in: `eae8539`

**Where:** the write loop in `analyze()` (`analyze/mod.rs:318`).

**What happens:** every analyzed item gets a suggestion row and status `proposed`, even
when the suggestion has no path and confidence 0. `Stats.items_inbox` drops to 0 and
`accept_all(0.0)` accepts nothing. §6.4 says low-confidence items stay in the inbox. The
app already works around it (`ItemList::Inbox` is `inbox` + `proposed`,
`catalog/query.rs:307`).

**Repro:** comics library with `x1.cbz`, `scan0002.cbz`, `Downloads/Saga v01.cbz`. After
scan and analyze: inbox count 3 → 0, three suggestions with `path = []`, confidence 0.

**Fix direction:** set `proposed` only when the suggestion has a leaf node. Keep the
pre-filled fields for the others, but leave them `inbox`.

**Done when:** the repro leaves all three items `inbox`; items with a path still become
`proposed`.

### C4 — `assign "D&D/5e/Adventures"` creates a category named `5e` (Medium, Reproduced)

- [x] Fixed in: `eae8539`

**Where:** `resolve_user_path` (`analyze/mod.rs:551`).

**What happens:** optional levels are skipped purely by counting names. In a TTRPG
library three names are read as system / category / product, so the result is a confirmed
category `5e` under `D&D` and an item titled "Adventures".

**Repro:** ttrpg library with `a.pdf`; `item_assign_path(uid, &["D&D", "5e",
"Adventures"], ..)`. Tree afterwards: `D&D [system] › 5e [category]`.

**Fix direction:** before skipping an optional level, check whether the name matches
known vocabulary at that level (existing child, seed entry, edition key) and take it if
so. Consider making the product title a separate argument in product libraries.

**Done when:** the repro yields `D&D › 5e › Adventures` (system, edition, category) with
no product title invented; `D&D/Adventures/Curse of Strahd` still skips the edition.

### C5 — Excluded files are marked `missing` (Medium, Reproduced)

- [x] Fixed in: `eae8539`

**Where:** `Recorder::mark_missing` (`scan/record.rs:331`).

**What happens:** a known location that the current filter no longer includes is treated
as vanished. On a small library it is marked `missing`; on a large one it trips
`suspicious_vanish`. The files are still on disk.

**Repro:** comics library with `A/one.cbz` and `A/two.pdf`, scanned. Change
`[scan] extensions` to `["cbz"]`, reopen, scan: `removed=1`, and `A/two.pdf` shows as
missing.

**Fix direction:** separate "excluded by the current filter" from "not on disk". Drop
excluded location rows (report a count) and leave them out of the mass-vanish ratio.

**Done when:** the repro reports the PDF as excluded, not missing, and a test covers a new
ignore glob the same way.

### C6 — One correction re-routes every similar item (Medium, Reproduced, Decided)

- [x] Fixed in: `eae8539` (core, CLI `--teach`) + `212ad2f` (picker checkbox)

**Where:** `Catalog::item_assign` (`review.rs:480`).

**What happens:** when the user corrects an item, the value analysis had extracted
becomes an alias of the node the user chose. That treats "this value was wrong for this
item" as "this value is another name for that node".

**Repro:** comics library with `Marvel/Marvel Masterworks v01.cbz`, `v02`, `v03`. Analyze,
then assign v01 to `Marvel/X-Men`, then analyze again. v02 and v03 are now suggested as
`Marvel › X-Men` at 0.921, titled "X-Men v02" and "X-Men v03", above the bulk-accept
threshold.

`correction_alias_converges_similar_items` (`tests/analyze.rs:891`) asserts this
behaviour today; it has to change with the decision below.

**Decision (2026-11-21): ask at correction time.**
- A correction applies to that item only. `item_assign` and `item_assign_path` keep
  writing the `user` signals for the item but no longer add extracted values as aliases
  on their own.
- Teaching is an explicit opt-in. Core: a parameter on the assign call naming the
  aliases to add (or a flag meaning "add the extracted values"). CLI: a flag on
  `archivist assign`. App: when the item's suggestion carried an unmatched extracted
  value that differs from the chosen node, the picker offers "Always file
  '<extracted value>' under <node>", unchecked by default.
- The existing guard stays: never take a name that a confirmed sibling owns.

**Done when:** in the repro, without the opt-in v02 and v03 keep their
`Marvel › Marvel Masterworks` suggestion; with it they follow to `X-Men`. The existing
test is rewritten to cover both cases.

### C7 — Normalisation strips all combining marks (Medium, Reproduced)

- [x] Fixed in: `eae8539`

**Where:** `normalize_text` (`ontology/normalize.rs:16`).

**What happens:** after NFKD every combining mark is removed, which is right for Latin
accents and wrong elsewhere. `normalize_name("ガンダム") == normalize_name("カンタム")`,
`"ばば" == "はは"`, and `"हिंदी"` becomes `"हद"`. These keys decide node identity, so
distinct series merge into one node.

**Fix direction:** strip only the Latin-range marks (U+0300–U+036F), recompose with NFC,
and treat any remaining mark as part of the word rather than as a separator.

**Done when:** tests show the three pairs above are distinct while `Glénat` still equals
`Glenat`.

### C8 — Search does not cover the assigned hierarchy (Medium, Reproduced)

- [x] Fixed in: `eae8539`

**Where:** `refresh_fts` (`catalog/mod.rs:229`).

**What happens:** the full-text row holds the title, paths and free-tag names. The names
of the item's publisher, series, system and so on are not indexed. In `catalog-only`
mode paths never gain those names, so the hierarchy is never searchable.

**Repro:** comics library with `Downloads/x1.cbz`; assign it to `Marvel/Daredevil`.
Searching `x1` finds 1 item; `Marvel` and `Daredevil` find 0.

**Fix direction:** index the names (and aliases) of the item's node path, and refresh the
row on assign, accept, and node rename, merge, move and reject.

**Done when:** the repro finds the item by both names, and a renamed node is found by its
new name.

### C9 — Late additions to an accepted product become separate items (Medium, Reproduced)

- [x] Fixed in: `eae8539`: partial: items grouped by the user (`grouping = user`) are left alone; nothing is offered as a suggestion yet

**Where:** `apply_group` (`analyze/mod.rs:381`).

**What happens:** grouping gives up when the main file's item is no longer undecided, so
files added to an accepted product's folder are never joined to it.

**Repro:** ttrpg library with
`D&D/5e/Adventures/Curse of Strahd/Curse of Strahd.pdf`. Scan, analyze, `accept_all(0.0)`.
Add `…/Curse of Strahd/Maps/castle.jpg` and `…/Curse of Strahd - Errata.pdf`, scan,
analyze. Result: two new `proposed` items with empty suggestions next to the accepted
product.

**Fix direction:** let analysis attach undecided extras to an accepted or filed main item
whose grouping is `auto`, without touching its assignment. For `grouping = 'user'` offer
it as a suggestion instead.

**Done when:** the repro ends with one item holding three files.

### C10 — PDF extraction memory and cancel latency (Medium, Read)

- [x] Fixed in: `eae8539`: partial: the 256 MB concurrent-PDF budget is a constant, not a setting; per-file cap lowered to 200 MB

**Where:** `pdf::extract` (`extract/pdf.rs:12`, 500 MB cap), `extract::run`
(`extract/mod.rs:237-243`).

**What happens:** `lopdf::Document::load_filtered` reads the whole file into memory
(confirmed in lopdf 0.36 `reader.rs`: `read_to_end`). Extraction runs on every core in
batches of 64, so peak memory is roughly cores × file size, and every PDF is read in full
a second time after hashing. Cancel is only checked between batches.

**Fix direction:** a byte budget for concurrent PDF loads (large files one at a time),
a cancel check per file, and a lower or configurable cap.

**Done when:** concurrency is bounded by bytes and a cancel during a batch returns before
the batch completes.

### C11 — `Library::find` does not handle relative paths (Low, Reproduced)

- [x] Fixed in: `eae8539`

**Where:** `Library::find` (`library.rs:243`), used by the CLI's `open_library`.

**Repro:** from the library root, `archivist scan Marvel` prints
`Error:  is not a directory` (empty path). From `Marvel/`, `archivist scan .` prints
`Error: . is not inside a library`, although `archivist scan` with no argument works
there.

**Fix direction:** make the path absolute (`std::path::absolute`) before walking up.

### C12 — Renamed or moved files are fully re-read (Low, Reproduced)

- [x] Fixed in: `eae8539`

**Where:** `scan::scan` and `Recorder::record_new_path`; `file_key` is `None` on Windows
(`scan/platform.rs:18`).

**Repro:** five files in `A/`, scan, rename the folder to `B/`, scan: `renamed=5
hashed=5`. Renaming the top folder of a large library re-reads all of it.

**Fix direction:** before hashing a path the catalog does not know, reuse the hash of a
vanished location with the same size and mtime (and file key where available). The
Windows key needs `GetFileInformationByHandle`; `winapi-util` is already in the
dependency tree.

### C13 — macOS dataless placeholders are not detected (Low, Read)

- [x] Fixed in: `eae8539`: not compiled on macOS locally; CI builds it

**Where:** `is_placeholder` (`scan/platform.rs:54-60`).

**What happens:** current macOS (iCloud Drive, and Dropbox and OneDrive through File
Provider) uses dataless files, not `.icloud` stubs. Hashing one downloads it, so a scan
can pull down a whole cloud library. The TODO says detection needs `libc`; it does not:
`std::os::macos::fs::MetadataExt::st_flags()` is in std, and `SF_DATALESS` is
`0x4000_0000`. I could not test this on Windows.

### C14 — All zero-length files become one item (Low, Reproduced)

- [x] Fixed in: `eae8539`

**Repro:** `A/one.pdf`, `B/two.pdf`, `C/three.pdf`, all empty: `items=1 blobs=1
duplicate_groups=1`.

**Fix (decided with D4):** the scan skips zero-length files and reports how many it
skipped. **Done when:** the repro yields no items and a skipped count of 3.

### C15 — The catalog's `library_id` is never checked (Low, Read)

- [x] Fixed in: `eae8539`

**Where:** `Library::finish_open` (`library.rs:222`). The id is written once and never
compared with `library.toml`, so a catalog copied in from another library is used
silently.

### C16 — Sidecars are not necessary (Medium, Decided)

- [x] Fixed in: `eae8539`

**Decision (2026-11-21): drop sidecars from v1.** The catalog stays in the library
folder (D2) and is protected by automatic backups (D3), and a filed item's path already
records where it belongs. Sidecars add a file to every folder (not hidden on Windows), a
second copy of the data to keep correct, and a file format to support, for little extra
recovery.

**Background:** sidecars are written only at the end of an Organize
(`filing::finish`, `filing/mod.rs:521-528`) and read only by a brand-new catalog
(`Library::scan`, `library.rs:321-326`), so they go stale after any later change.
Reproduced: after a field change and after a node rename, the sidecar kept the old
values until the next Organize.

**What to do:**
- Remove the sidecar module, the `[filing] sidecars` setting, the write at the end of
  filing and the rebuild on a new catalog's first scan. A `library.toml` that still has
  the key must keep loading.
- Keep the sync-folder detection; the D2 warning uses it.
- Remove sidecars from `design.md` (§1, §3, §4, §8.1 and open question 3).

**Done when:** nothing writes or reads `.archivist.json`, and the design no longer
describes sidecars.

---

## Tauri shell

### S1 — A failed open closes the library that was open (High, Read)

- [x] Fixed in: `212ad2f`

**Where:** `AppState::replace` (`app/src-tauri/src/state.rs:381-383`), called from
`library_create`, `library_open` and the settings reopen (`lib.rs:79`, `110`, `205`);
`app/src/state/useMenuEvents.ts:21-27`.

```rust
let mut guard = self.guard();
drop(guard.take());
let lib = open()?;
```

**What happens:** with library A open, File › Open Library on a folder that is not a
library drops A (scan stopped, lock released, menu disabled) and then fails. The UI shows
a toast and keeps A on screen; every later command returns "No library is open".
`CreateLibrarySheet.tsx:100-103` also lets a double Enter send `library_create` twice,
and the second closes the first.

**Fix direction:** open the new library first and swap on success. For the settings
reopen of the same root, restore the old state on failure. On the UI side, treat a failed
open as "check what is open now".

**Done when:** an IPC test opens A, fails to open a non-library, and A still answers
`items_query`.

### S2 — Open and Reveal refuse valid files (High, Read)

- [x] Fixed in: `eae8539` (`LocationInfo.disk_path`, exact `location_get`) + `212ad2f`

**Where:** `items::is_catalogued` (`items.rs:377-382`), `catalogued_path` (`lib.rs:221-227`),
`files::resolve` (`files.rs:26-28`).

Two separate causes:

1. **50-candidate search.** The check runs a full-text search on the path and looks at
   the first 50 results by title. With `Marvel/X-Men/X-Men 1.cbz` next to a hundred
   `Uncanny X-Men` issues, the terms match all of them, the target is not in the first
   50, and the user gets "That file isn't part of this library."
2. **NFD names on Windows.** `files::resolve` joins the NFC catalog path onto the root.
   Core now stores the on-disk spelling in `locations.disk_path`, but the shell never
   reads it and `LocationInfo` (`catalog/query.rs:160-172`) does not expose it.

**Fix direction:** use `Catalog::location_get(path)` for an exact lookup, have it return
the disk spelling, and resolve from that.

**Done when:** an IPC test reveals a file that has more than 50 search candidates ahead
of it, and (on Windows) a file with an NFD name.

### S3 — Scan and analysis problems never reach the user (Medium, Read)

- [x] Fixed in: `212ad2f`

**Where:** `ScanJob::work` (`state.rs:274-294`). It reads counts and `cancelled` only.
`ScanReport.errors`, `ScanReport.suspicious_vanish` and `AnalyzeReport.extract.errors`
are dropped, and `Library::scan_confirm_missing` is not wired. With a half-synced or
partly unreadable library the banner says "done".

**Done when:** the `done` event carries the error count and the vanish flag, the UI shows
them, and the user can confirm or dismiss a suspicious vanish.

### S4 — The state mutex is held while joining the worker thread (Medium, Read)

- [x] Fixed in: `212ad2f`: cancel within a single file depends on C10

**Where:** `ScanTask::stop` (`state.rs:66-70`), reached from `replace` (`:382`) and
`close` (`:389-391`) with the guard held; `RunEvent::Exit` (`lib.rs:458-462`) joins on
the main thread.

**What happens:** closing or switching libraries during a long hash or a large PDF batch
blocks every other command until the thread finishes. On exit the process lingers
without a window and keeps the library lock. The join now also waits for the analysis
that follows the scan.

**Fix direction:** take the `OpenLibrary` out under the lock and drop it outside; make
cancel take effect within a file (see C10); bound the join on exit.

### S5 — A worker panic leaves the library "scanning" forever (Medium, Read)

- [x] Fixed in: `212ad2f`

**Where:** `ScanJob::run` sets `finished` only on the normal path (`state.rs:351`). After
a panic, `scan_start` is a silent no-op, every write returns the busy error
(`state.rs:174-177`), and no terminal event is sent.

**Fix direction:** a drop guard (or `catch_unwind`) that sets `finished` and emits an
`error` event.

### S6 — Scan lifecycle (Medium, Reported)

- [x] Fixed in: `212ad2f`

- `library_create` (`lib.rs:92`) and `library_open` (`lib.rs:117`) start a scan
  themselves, and `CreateLibrarySheet.tsx:37` calls `scanStart()` as well. On a small
  folder the first scan can finish before the second call arrives, so the folder is
  scanned and analyzed twice.
- The event listener exists only inside `LibraryScreen.tsx:39`. If the first events are
  missed, the UI's `scan` state stays null and review actions fail with the busy error.
- There is no command to ask for the current scan state, for example after a reload.
- `firstRun` is cleared only on `done` (`ScanBanner.tsx:49-52`); after a cancelled or
  failed first scan, a later rescan jumps the user to Review.

**Fix direction:** one owner for starting scans, a `scan_status` command, and a listener
mounted at app level that syncs on mount.

### S7 — Plan, apply, undo and history are stubs (Medium, Read)

- [x] Fixed in: `212ad2f`

**Where:** `plan_build` returns an empty plan (`lib.rs:362-370`), `plan_apply` and
`plan_undo` return "not available" (`:374-390`), `history_list` is empty (`:394-397`),
and `to_organize` is hard-coded to 0 (`items.rs:370`).

Core has `Library::{plan, apply, undo, history_list, pending_journals, journal_resume,
journal_rollback}` since `2c68e60`; none is called from the shell and `plan://progress`
is never emitted. The visible effect: Review offers "Organize N items…" and Organize
answers "Everything is already in place". When this is wired, include the pending-journal
prompt on open (§8 step 5) and see F5.

### S8 — Provider settings report "saved" and are discarded (Medium, Read)

- [x] Fixed in: `212ad2f`

**Where:** `settings.rs:48` returns `providers: Vec::new()` and save never writes them;
`SettingsSheet.tsx:39-43` toasts "Settings saved". Hide or disable the editor until M7,
or persist the values. See D1 before persisting anything.

### S9 — `library_create` and `library_open` take any path (Low, Read)

- [x] Fixed in: `212ad2f`

**Where:** `lib.rs:65`, `lib.rs:100`. §2 says the webview never gets filesystem access,
but these accept an arbitrary `root` string, so that rule rests on the folder dialog
being called from JS. Opening the dialog inside the Rust command would close it. Also,
the `.archivist` guard in `files.rs:18` is case-sensitive and checks only the first
segment.

### S10 — The recent list forgets libraries on unplugged drives (Low, Read)

- [x] Fixed in: `212ad2f`

**Where:** `RecentStore::list` (`recent.rs:76-86`) rewrites the file without any entry
whose `.archivist` is not currently a directory. Keep the entry and mark it unavailable.

### S11 — CSP origins (Low, Reported)

- [x] Fixed in: `212ad2f`

**Where:** `tauri.conf.json:24`. There is no `connect-src ipc: http://ipc.localhost`, so
IPC falls back to `postMessage` (slower for 400-row pages). `img-src` has `asset:` but
not `http://asset.localhost`, which Windows will need once thumbnails exist. Not run.

### S12 — Weak spots in `tests/ipc.rs` (Low, Reported)

- [x] Fixed in: `212ad2f`

- The cancel test accepts `done` (`ipc.rs:321`), so it passes if cancel does nothing.
- The busy check in `scan_analyze_review` is conditional (`ipc.rs:592-594`), so it passes
  if the write is never refused.
- `reveal_path` is tested for refusals only; there is no positive case.
- Nothing covers close or switch during a scan, or the recent list with a missing root.

---

## Frontend

### F1 — Key handlers fire through open menus (High, Read)

- [x] Fixed in: `212ad2f`

**Where:** `ReviewScreen.tsx:195` (bulk accept), `ReviewScreen.tsx:337` (card accept),
`LibraryScreen.tsx:57-63` (Space opens the preview).

```ts
if (e.key !== "Enter" || t.closest("button, input, textarea, [role=dialog]") || useUI.getState().sheet) return;
e.preventDefault();
onAccept();
```

**What happens:** the handlers listen on `window` and exclude buttons, inputs and
dialogs, but not menus. A Radix menu item is a `div[role=menuitem]`. Pressing Enter on
"Scan for changes" in the sidebar menu also accepts the current card, or accepts every
confident suggestion when the bulk view is showing. There is no confirmation and no undo
for that. Not run in the app; the Radix markup is from memory.

**Fix direction:** ignore events that are `defaultPrevented` or come from inside
`[role=menu]`, or attach the handlers to the review container instead of `window`.

**Done when:** confirmed in the running app that Enter and Space on a menu item do
nothing else.

### F2 — Optimistic accept loses its rollback (Medium, Read)

- [x] Fixed in: `212ad2f`

**Where:** `ReviewScreen.tsx:66-67` and `doLeave` (`:84-88`).

```ts
hide(ids);
accept.mutate({ ids, nodeId }, { onError: failed(ids) });
```

A per-call `onError` passed to `mutate` runs only for the latest call when calls overlap
(TanStack Query behaviour). Press Enter three times quickly; if the first accept fails
(the busy refusal is now a real cause), the item stays hidden and no toast appears. Use
`mutateAsync` with a `try/catch` per call, or roll back in the mutation-level `onError`
using its variables.

### F3 — Items without a suggestion cannot get a new place (Medium, Reported)

- [x] Fixed in: `212ad2f`

**Where:** `HierarchyPicker.tsx:46-47` and `choose()` (`:86-97`).

With an empty suggestion the picker's parent is null, so "Create" always fails in a
multi-level library; such items can only be assigned to leaves that already exist. These
are exactly the items analysis could not place (C3). Separately, `choose()` has no
pending guard, so a double Enter picks twice.

### F4 — The query cache is not scoped per library (Medium, Read)

- [x] Fixed in: `212ad2f`

**Where:** `queries.ts:16-22` uses keys such as `["lib", "stats"]`; `Welcome.tsx:23-24`
only invalidates and `LibrarySidebar.tsx:106-107` does nothing on close. Close A and open
B within the cache time and B shows A's counts, tree and grid until the refetch lands;
clicking one of A's items errors. Put the library id in the keys or remove `["lib"]`
queries on close and open.

### F5 — Organize dialog lock and recovery (Medium, Reported)

- [x] Fixed in: `212ad2f`

**Where:** `LibraryScreen.tsx:51-53`, `Dialog.tsx:25`, `OrganizeSheet.tsx:106-110`.

Mock-only today, real once S7 is wired:

- `Ctrl+,` or the native Settings menu replaces the "locked" sheet during an apply; the
  apply finishes unseen and its error is wiped on reopen. New, Open and Close in the
  native menu close the library mid-apply.
- After a failed apply the sheet offers only Close, and History shows `partial` as a
  badge with no action.
- `Backend` has no cancel, resume or rollback, and `planApply(plan.id)` never passes
  `exclude`.

### F6 — The mock backend ships in production (Low, Read)

- [x] Fixed in: `212ad2f`

**Where:** `api/index.ts:2,12` imports `mockBackend` statically and chooses at runtime, so
the demo data is in `dist/assets/index-*.js`. Inside Tauri the real backend is always
chosen. Load the mock only in dev builds.

### F7 — Scroll position carries across views (Low, Reported)

- [x] Fixed in: `212ad2f`

**Where:** `BrowseView.tsx:73-77` renders the grid and table without a key and
`queries.ts:50` keeps the previous data mounted, so a new view opens at the old scroll
offset and briefly shows the old rows under the new title.

### F8 — No frontend tests or lint (Low, Read)

- [x] Fixed in: `212ad2f`

`app/package.json` has `dev`, `build`, `typecheck` and `tauri`. §10 lists `npm test`. CI
runs only `npm ci` and `npm run build` for the frontend, and only on pushes to `main` and
on pull requests.

### F9 — Smaller defects (Low, Reported)

- [x] Fixed in: `212ad2f`

- `QuickPreview.tsx:27`: `api.openPath` has no `catch`.
- `queries.ts:56`: mutations invalidate only on success, so a failed undo leaves lists
  stale; the scan-error branch (`ScanBanner.tsx:71-73`) does not invalidate either.
- `HistoryScreen.tsx:58`: other rows' Undo stay enabled during an undo.
- `SettingsSheet.tsx:356`: `command.trim().split(/\s+/)` breaks paths with spaces.
- `SettingsSheet.tsx:298`: `KIND_META[p.kind]` is unchecked and there is no error
  boundary, so an unknown provider kind blanks the app.
- `SettingsSheet.tsx:192-204`: HTML5 drag reorder probably does nothing on Windows unless
  `dragDropEnabled` is false in `tauri.conf.json`. Alt+arrow works.
- `SettingsSheet.tsx:30`: `structuredClone` needs Safari 15.4; `vite.config.ts:14`
  targets `safari15`.
- `lib/presets.ts:38`: `[a-z_]+` skips level ids that contain digits in the preview.
- `useItemList.ts:64,79`: ArrowUp in the top row jumps to the first item.
- `CreateLibrarySheet.tsx:161`: a stale `create.error` reappears on reopen.

---

## Design document

### D1 — Providers in `library.toml` (High, Decided, applies from M7)

- [x] Design doc updated in: `eae8539`: design §3/§7 updated; implementation follows in M7

§3 and §7 put the enabled list, the command to run and the LLM endpoint in
`library.toml`, which lives in the portable library folder. Keys are "referenced by
name". §7.3 says providers are off until enabled per library, but the enablement is in
the same file.

Consequence: opening a library someone else made (shared, synced, downloaded) and running
Analyze can execute `command = [...]` from that folder, or send extracted text and a
keychain key to an endpoint the library chose.

**Decision (2026-11-21): per-machine consent.**
- Provider definitions may stay in `library.toml`, so a library still describes itself.
- A provider runs only after this machine approved it. Approvals live outside the
  library (app settings; the CLI needs the same store and a command to grant one), keyed
  by library id, provider id and a hash of that provider's config table. A changed
  config is unapproved and asks again, showing what will run or where data will go.
- Core takes the set of approved providers as input. It never treats
  `[providers] enabled` in `library.toml` as permission.
- A key is bound to the endpoint it was entered for and is never sent anywhere else.
- `TagRequest.path` is absolute only for command providers; HTTP providers get the
  library-relative path.
- The cache key includes a hash of the provider's config (model, prompt, endpoint), not
  only id and version.

**Now:** update §3 and §7 of `design.md` to say this, and settle S8 by hiding the
provider editor until M7. **At M7:** tests that an unapproved or changed provider does
not run, and that a key is not sent to a different endpoint.

### D2 — The sync story (High, Decided)

- [x] Fixed in: `eae8539` (stamp, warnings, checkpoint) + `212ad2f` (open-anyway dialog, heartbeat, banners). Known gap: the heartbeat cannot run while a scan or Organize holds the library for more than 10 minutes

Goal 1 says a library can be synced. §3 says the lock "prevents two writers".

- The lock is an OS file lock. It does not travel through Dropbox, OneDrive or iCloud, so
  two machines can both hold it.
- A live SQLite database (WAL plus `-wal` and `-shm`) inside a synced folder is a known
  source of conflict copies and corruption.
- Core has `Library::location_warning` (`library.rs:350`) for sync folders and network
  shares, but nothing in the shell calls it.

**Decision (2026-11-21): keep the catalog in the folder, warn, and stamp the machine.**
A library is used from one machine at a time.

- While a library is open, keep a small stamp file in `.archivist/` holding a stable
  machine id (generated once per install), the host name for display, and a heartbeat
  time refreshed about once a minute. Remove it on a clean close. Write it atomically.
- Use a separate file for the stamp, not the OS-locked `lock` file. Sync clients
  generally cannot upload a file that is exclusively locked, so a stamp inside it would
  never reach the other machine.
- On open, a fresh stamp from another machine refuses the open with a message naming
  that machine and the time, with an explicit "open anyway" for the case where the other
  machine crashed or the sync is behind. A stale stamp is taken over.
- Surface `Library::location_warning` in the app on create and open, and in
  `archivist info`.
- On open, warn when the folder holds a sync client's conflict copy of the catalog.
- Reword goal 1 and §3 of `design.md`: the folder can be moved, copied and synced, but
  it is opened from one machine at a time, and the lock is per machine.

Suggested, not part of the decision: in a detected sync folder, checkpoint the WAL on
close (or use the rollback journal, as is already done for network shares) so that a
closed library is one consistent file for the sync client.

**Done when:** tests show a fresh foreign stamp refuses the open, a stale one does not,
the override works, and the stamp is gone after a clean close; the warning is visible in
the app and the CLI.

### D3 — "The catalog is rebuildable" (Medium, Decided)

- [x] Fixed in: `eae8539` (snapshots, restore, CLI) + `212ad2f` (restore prompt, Settings › Advanced)

§3 states this without qualification. Per §8.1, sidecars are written only for folders
holding *filed* items, are off by default outside known sync folders, and hold item
decisions (uid, title, content hashes, hierarchy path, fields, reading status, tags).
Not covered: items accepted but not yet filed, file roles, node aliases, merges, rejected
names, confirmed status, and user signals.

**Decision (2026-11-21): catalog backups.** Sidecars are not necessary and are dropped
(C16); the backups are the recovery path.

- Archivist keeps automatic snapshots of the catalog in `.archivist/backups/`: one when
  a library is opened, taken before any migration runs, skipped when nothing changed
  since the last one, keeping the most recent few (five is a reasonable start).
- A snapshot is made with SQLite's backup API or `VACUUM INTO`, never by copying the
  file of a database that is in WAL mode.
- Restore: a CLI command to list and restore snapshots; in the app, when the catalog
  fails to open or fails an integrity check, offer the latest snapshot. A scan after a
  restore reconciles the files.
- Reword §3: the catalog is protected by the snapshots, not rebuilt from sidecars. If
  the whole `.archivist/` folder is deleted, a new scan and analysis recover what the
  folder structure shows; other decisions are lost.

**Done when:** a test damages the catalog, restores the latest snapshot, and finds
aliases, rejected names and accepted items intact; retention keeps the configured number;
§3 is reworded.

### D4 — One blob can belong to only one item (Low, Decided)

- [x] Fixed in: `eae8539`

`blobs.item_id` is a single reference. The same file shipped with two products belongs to
one of them; per §8.1 the other copy is a "duplicate" left in place when its product is
filed. Zero-length files are the degenerate case (C14).

**Decision (2026-11-21): accept and document.** The one-item-per-content model stays.

- §4 of `design.md` states the limit and what happens to the second copy.
- The plan preview names the duplicates it will leave in place, in the CLI and, once S7
  is wired, in the app.
- The scan skips zero-length files (C14).

**Done when:** the doc is updated, the preview lists duplicates, and C14 is fixed.

### D5 — Contradictions in the document (Low, doc fix)

- [x] Fixed in: `eae8539`

- §4.1 line 170 says hashing is "memory-mapped, multithreaded via `rayon`"; the M1 notes
  say files are streamed with no mmap.
- §4.1 line 166 says the hash is checked before and after each move; §8 and §8.1 check
  the stat first and rehash only on a mismatch.
- §5 line 303-306 says presets define "extractor hints" and are copied into
  `library.toml` so a library never depends on the app's preset. §6.5 says the seed is
  read from the built-in preset at analysis time (`Library::seed`, `library.rs:441`), and
  analysis behaviour is keyed on the level names `publisher`, `author`, `series`,
  `edition` and `category` (`analyze/evidence.rs:274-275`, `analyze/mod.rs:137-138`). A
  custom schema gets none of it.
- §6.4 says low-confidence items stay in the inbox (C3).
- §8 mentions only `.icloud` files (C13).
- §2 promises `specta` bindings; the types in `dto.rs` and `types.ts` are mirrored by
  hand.
- §3 says the lock prevents two writers without saying "on one machine" (D2).
- §10 lists `npm test` and a bundle step in CI; neither exists (F8).
- `README.md:8` still says milestone M0.

---

## What held up

- The filename parser took about 1.2 million generated inputs (mixed scripts, emoji,
  combining marks, separators) without a panic.
- Shell path handling stops `..`, absolute paths, drive prefixes and symlink escapes.
- All 30 registered commands and their DTOs match the TypeScript side.
- The three Tauri event listeners clean up correctly; infinite-query cursors and
  virtualizer keys are fine; there is no `any`.

---
---

# Second review — 2026-11-22, `main` at `b3327d1`

Everything above is the first review and is ticked. This part is new: it re-checks those
findings on the merged code and lists what the merge added. Line numbers refer to
`b3327d1`.

## How to use this part

- Same conventions as above. Verification labels:
  - **Reproduced** — I ran it against the built code (a scratch harness on
    `archivist-core`, or the CLI in a temporary library) and saw the wrong result.
  - **Read** — I confirmed the cited code myself; not executed.
  - **Reported** — found by one of seven reviewer subagents by reading; I did not re-read
    every cited line.
- New ID families: `O` organize and filing, `P` look-up providers, `X` reading file
  content, `I` the indexing plan. `C`, `S` and `F` continue their numbering.
- Each finding says how to fix it. Add a regression test for every **Reproduced**
  finding; the repro is written so it can become one.
- Not executed anywhere in this review: the desktop app itself, macOS code paths, live
  cloud clients, and anything needing two computers.

Build state: 406 Rust tests pass (4 ignored); `cargo fmt --check` and
`cargo clippy -D warnings` are clean; `tsc`, `eslint` and all 76 Vitest tests pass.

## Fix first

| ID | What |
|----|------|
| C17, C18 | One odd file stops analysis for the whole library |
| O1 | `plan`, `organize` and the app's stats crash on a duplicate copy |
| C24, C25 | A missing catalog opens as an empty library; restore ignores another computer's stamp |
| O2, O3 | Journals can move files outside the library; a crash during a swap loses Undo |
| C21, C22 | Extracted details and cloud downloads can attach to the wrong book |
| X1, X2 | A small crafted `.cb7` or PDF aborts the app |
| F10 | The EPUB sanitiser can be skipped |
| P1, P2 | Look-ups touch paths, and can run a program, outside what was approved |

## Earlier findings: status

31 of 42 are fixed, 11 partly, none ignored. I re-ran C1, C3–C9, C11, C12 and C14.

| ID | Status now | What remains and how to fix it |
|----|-----------|--------------------------------|
| C2 | Partly | Runs are now stable, but round two of the same run spots the nodes round one proposed (`evidence.rs:344`, `:351`; `vocab.rs:590`), so the inflation moved inside one run. Fix: a node proposed in this run or still `proposed` must not count as a known name for spotting or for the 0.85 folder match; cap any suggestion whose path has no confirmed or seeded node above the top level below 0.8. `c2_reanalysis_is_stable` should assert that, not only run-to-run equality. `MAX_ROUNDS = 4` (`mod.rs:272`) commits silently when hit: report it. |
| C9 | Partly | Hand-placed items (`grouping = 'user'`) never receive late files and nothing is offered. Any non-document file in a product folder now joins an accepted item without review. Fix: offer late files for user-grouped items as a suggestion; show attached files in Review as "added to …" with an undo. |
| C10 | Partly | Only file bytes are budgeted (`extract/mod.rs:428`). lopdf's own allocations are not (see X2), and the budgets of extraction, thumbnails and the reader are separate 256 MB pools. PDFs over 200 MB are recorded as done and never retried. Fix: one shared budget; see X2 for the real fix (move lopdf out of process or drop it for PDFium). |
| C13 | Partly | `SF_DATALESS` and the Windows attributes are checked in the scan walk and `cloud.rs` only. Extraction (`extract/mod.rs:363`, `:442`), thumbnails (`thumbs/mod.rs:300`) and look-up text (`providers/run.rs:561`, `providers/text.rs:24`) trust the last scan's `present` and will download a file the cloud client has evicted since. Fix: one helper, "open for reading if still local", that re-checks the placeholder state immediately before every open and skips or queues otherwise. Filing's `verify` needs the same guard. |
| S3 | Partly | `details_unreadable` reaches the store (`app/src/state/store.ts:199`) but nothing renders it; no test for the unreadable counts. Fix: show it next to the other scan notices. |
| S4 | Partly | A finished scan thread is still joined under the state mutex (`state.rs:605-607`); `ScanTask::stop` has no timeout (`state.rs:136-138`); `shutdown` takes the guard on the main thread before its timer starts (`state.rs:958`). Fix: take the task out under the mutex and join outside it, with a bound. |
| F1 | Partly | `<summary>` is not in `CONTROLS` (`app/src/lib/keys.ts:4-23`), and Review renders the scan banner, whose notices are `<details><summary>`: Enter on "Show them" accepts every sure item. `[role=listbox]` is in `CONTROLS`, and the grid and table are listboxes, so Space no longer opens the preview from the list. Fix: add `summary` and `details`; for the list, check the key against what a listbox actually uses instead of excluding it wholesale. Add tests for both. |
| F4 | Partly | `useReader.target` is never cleared (`app/src/state/reader.ts:20-24`), so the next library mounts the reader with the old item. Scan, look-up, cloud and thumbnail events carry no library id. `openFlow.ts:11` refetches A's keys against B. Fix: reset the reader store with the others; put the library root (or a session id, see S13) in every event and drop mismatches. |
| F8 | Partly | Tests and lint exist, but CI is `workflow_dispatch` only and the release workflow runs neither. Fix: run `npm test`, lint and `cargo test` in the release workflow before building. |
| D1 | Partly | Consent, hashing and key binding are in place. Gaps are P1–P5 and P8. |
| D2 | Partly | See C27. |

---

## Core

### C17 — A value with no letters or digits stops analysis for the whole library (High, Reproduced)

- [x] Fixed in: 5137388

**Where:** `Vocab::match_text` (`analyze/vocab.rs:441`), `target_of`
(`analyze/resolve.rs:259`), the write loop (`analyze/mod.rs:411`).

**What happens:** a level value whose normalised key is empty (`?`, `!!!`, `-`, `…`)
matches nothing, so round one proposes a node with no alias. Round two cannot match that
node either, proposes it again, and the insert fails with `a series named '!!!' already
exists there`. The whole run rolls back, every time, for every item.

**Repro:** comics library with `Image/!!!.cbz` and `Image/Saga/Saga v01.cbz`; scan,
analyze. Or one CBZ whose `ComicInfo.xml` has `<Publisher>?</Publisher>`.

**Fix:** drop candidates whose key is empty before they reach `target_of` (in
`Builder::push` and in `resolve_user_path`, which should return the same error
`node_create` gives). As a second line, an insert conflict for one node must skip that
item's suggestion, not abort the run.

**Done when:** both repros analyze cleanly and the odd file simply has no suggestion.

### C18 — Chained supplements stop analysis with a foreign-key error (High, Reproduced)

- [x] Fixed in: 5137388

Found by the other review (`docs/reviews/2026-11-22-app-and-indexing.md`); confirmed.

**Where:** `group::plan` (`analyze/group.rs:368`, `:385`), `apply_group`
(`analyze/mod.rs:509`).

**What happens:** `Big_Book.pdf`, `Big_Book_Maps.pdf` and `Big_Book_Maps_Player.png` in
one folder. The middle file is an extra of the first and the parent of the third. The
second join refers to an item the first join already deleted: `catalog error: FOREIGN KEY
constraint failed`, and no item in the library gets analyzed.

**Fix:** resolve group chains to their final owner before applying (union-find over the
planned groups), so every member joins the surviving item once.

**Done when:** the repro yields one item with three files, in either processing order.

### C19 — The fuzzy-match cap is bypassed (Medium, Reproduced)

- [x] Fixed in: 5137388

**Where:** `resolve` adds the raw value of a fuzzy match as an alias while the node is
unsaved (`analyze/resolve.rs:398-407`); `similarity` returns 1.0 for reordered words
(`ontology/normalize.rs:143`).

**What happens:** `Marvel/Wolverine/Wolverine v01.cbz`, `v02`, and
`Marvel/Wolverines/Wolverines v01.cbz`. Round one caps the fuzzy match at 0.7 but stores
`wolverines` as an alias; round two is then an exact match. Result: "Wolverines v01" is
suggested under `Wolverine` at 0.946 and retitled "Wolverine v01", above the bulk-accept
threshold. Design §6.5 says fuzzy matches are never bulk-accepted. `Superman Batman` and
`Batman Superman` are also treated as the same name at full quality.

**Fix:** never store an alias from a fuzzy match; remember per item that a level was
matched fuzzily and keep its cap through later rounds. Score reordered words below 1.0
so they are fuzzy too. `resolve_user_path` should treat only exact matches as existing.

**Done when:** the repro keeps "Wolverines v01" below 0.8, and
`fuzzy_matches_are_never_bulk_accepted` covers an unsaved node.

### C20 — Alt-format grouping ignores the year in brackets (Medium, Reproduced)

- [x] Fixed in: 5137388

**Where:** `group::plan` keys on `stem_key(name)` (`analyze/group.rs:397`), which drops
bracket groups.

**What happens:** `DC/Batman/Batman 001 (2011).cbz` and `Batman 001 (2016).cbr` become
one item with the 2016 issue as an "alt-format". Since C9 this also applies to accepted
and filed items.

**Fix:** include the parsed year (and volume and issue) in the key; group only when they
agree or are absent on both.

### C21 — Extracted details are bound to a path, not to verified content (High, Reproduced)

- [x] Fixed in: 5137388 (helper path kept in merge 529dc2f)

Found by the other review; confirmed.

**Where:** `extract::run` reads `root.join(path)` and writes the signals and
`content_ver` under the catalog's hash for that path (`extract/mod.rs:442`, `:479-484`).
Thumbnails and look-up text read the same way.

**What happens:** scan a CBZ whose series is "Original"; replace the file with another
comic; analyze; restore the original; scan and analyze again. The item still says
"Replacement": the wrong comic's details were stored under the original's hash and
marked done, so they are never re-read.

**Fix:** before reading, compare the file's size and mtime with the location row; after
reading, compare again. On any difference, discard the result and leave the blob
unextracted so the next scan re-queues it. The same contract belongs in thumbnails,
look-up text and the planned text index (see I2).

**Done when:** the repro reports "Original" at the end, and a file replaced between scan
and analyze is reported as "changed, scan again" instead of being read.

### C22 — A downloaded cloud file can merge two different books (High, Reproduced)

- [x] Fixed in: ff396d7

Found by the other review; confirmed.

**Where:** placeholder handling in `scan/record.rs:169-172`, `:333-335`, `:593`, `:659`.

**Repro:** `x/A1.cbz` and `y/A2.cbz` with the same content, `z/B.cbz` different. Scan.
Replace `x/A1.cbz` with a stub `x/.A1.cbz.icloud`; scan. Replace the stub with a real
`x/A1.cbz` holding B's bytes; scan. The catalog goes from two items to one: A's item is
gone and A's untouched copy `y/A2.cbz` now belongs to B's item.

**Fix:** when a placeholder path turns out to hold other content, re-attach only that
location. Merge a whole item into another only if the item consists of that placeholder
alone. Never move blobs that still have their own present locations.

**Done when:** the repro ends with two items, A owning `y/A2.cbz` and B owning both of
its paths.

### C23 — Copy, then edit, gives two files one identity depending on file names (Medium, Reproduced)

- [x] Fixed in: ff396d7

Found by the other review; confirmed.

**Where:** `Recorder::record_hashed` (`scan/record.rs:240-257`) asks whether the old
content "still lives at another path" using locations already in the catalog.

**What happens:** scan `A.pdf`; copy it to `Z.pdf`; edit `A.pdf`; scan. `A.pdf` is
processed first, `Z.pdf` is not in the catalog yet, so the edit supersedes and both
contents end up in one item. With the names the other way round the result is correct
(two items), as design §4.1 intends.

**Fix:** decide supersession after all files of the scan are hashed: first record which
old hashes still have a live path in this scan (old or newly found), then assign.

**Done when:** both name orders give two items.

### C24 — A missing catalog opens as a new, empty library (High, Reproduced)

- [x] Fixed in: 78805d3, app 694daf8

**Where:** `backup::on_open` returns early when there is no catalog (`backup.rs:131`);
`Catalog::open` then creates one (`catalog/mod.rs:38`).

**What happens:** with three snapshots in `.archivist/backups`, delete
`catalog.sqlite3` (or let a sync client deliver `library.toml` first) and run any
command: exit 0, zero items, no warning. Later sessions snapshot the empty lineage and
rotate the good snapshots out.

**Fix:** separate "create" from "open". `Library::open` on a library whose
`library.toml` exists but whose catalog does not must return a distinct error
(`CatalogMissing`), and the app and CLI must offer the latest snapshot, exactly as for
`CatalogDamaged`. Only `Library::create` may create a catalog. Never prune snapshots of a
different lineage (store the library id and a lineage marker in each snapshot's name or
metadata).

**Done when:** the repro refuses to open and offers the newest snapshot.

### C25 — Restore ignores the other-computer stamp, and has unsafe steps (High, Reproduced)

- [x] Fixed in: 78805d3, app 694daf8

Found by the other review; confirmed.

**Where:** `backup::restore` takes only the OS lock (`backup.rs:214-240`).

**What happens:** with a fresh stamp from another machine, `archivist info` refuses, but
`archivist restore <snapshot>` succeeds without `--force-open`, replaces the catalog and
leaves the stamp. Also: the staged copy is not fsynced, the `-journal` file of a
rollback-mode catalog is not handled, and between moving the old catalog aside and
renaming the new one in there is no catalog (which C24 then turns into an empty one).

**Fix:** restore must go through the same ownership check as open (lock, stamp, force
flag) and hold it for the whole replacement. Fsync the staged file; handle `-journal`;
leave a small marker file during the swap so an interrupted restore is finished or
undone on the next open.

### C26 — A failed snapshot blocks opening; a foreign catalog is snapshotted first (Medium, Read)

- [x] Fixed in: 78805d3, app 694daf8

**Where:** `library.rs:364-368`: `backup::on_open(…)?` runs before `Catalog::open` and
before the library-id check.

**What happens:** a full disk at `VACUUM INTO`, or a snapshot file the sync client holds
while `prune` deletes it, makes the library unopenable; the only way out is editing
`keep = 0` by hand. A catalog from another library is snapshotted (evicting a real one)
and migrated before `WrongCatalog` is returned; the app then offers that foreign
snapshot as "latest".

**Fix:** a snapshot failure is a warning on the open result, not an error. Check the
library id on a read-only connection before snapshotting or migrating. Clean up `.tmp`
leftovers.

### C27 — The machine stamp does not stop two writers (Medium, Read)

- [x] Fixed in: 78805d3, app 694daf8

Remaining part of D2.

**Where:** `StampHandle::heartbeat_at` writes without reading (`stamp.rs:156-162`); the
CLI never calls it; freshness compares two machines' clocks (`stamp.rs:57`).

**What happens:** machine A sleeps for eleven minutes, or runs a long `archivist scan`
(no heartbeat at all in the CLI). B sees a stale stamp and takes over with a warning. A
wakes, overwrites B's stamp and both write the catalog. A clock ten minutes ahead sees
a live stamp as stale. `machine-id` lives in roaming `%APPDATA%`, so two machines of one
user can share it.

**Fix:**
- Read the stamp before every heartbeat; if it names another machine, stop writing and
  tell the user (`TakenOver`).
- Start a heartbeat thread for every writable session in core, so the CLI gets it too.
- Re-check ownership after a long gap between heartbeats (sleep).
- Add tolerance for clock skew, and treat a heartbeat from the future as fresh only up
  to a bound.
- Keep `machine-id` in the local (non-roaming) data folder and compare the host name too.

### C28 — After a crash or Ctrl-C, innocent files are marked as the cause (Medium, Read)

- [x] Fixed in: 68588e7

**Where:** `attempt::begin` (`attempt.rs:51-53`); used by extraction
(`extract/mod.rs:438-441`) and covers (`thumbs/mod.rs:302-308`). The CLI has no Ctrl-C
handling (`archivist-cli/src/main.rs:466`, `:550`).

**What happens:** when the process dies for any reason, every worker's current file has
a marker. On the next run all of them are recorded as "stopped Archivist last time" at
the current version: no metadata, or a permanent "no cover", until a version bump.

**Fix:** after an unclean exit, retry the marked files one at a time (in a child
process, or serially with a fresh marker each); only a file that dies again alone is
recorded. Wire Ctrl-C to the cancel flag in the CLI and clear markers on a clean cancel.

### C29 — Excluding files deletes online-only items, and leaves empty ones behind (Medium, Read and Reproduced)

- [x] Fixed in: ff396d7, 68588e7

**Where:** `Recorder::mark_missing` (`scan/record.rs:461`, `:480-494`).

**What happens:** adding `*.pdf` to the ignore list and scanning deletes the items of
online-only PDFs together with their placement, tags and reading state
(`record.rs:488-492`). Local files that become excluded keep their item, which is then
listed and counted in the inbox with no files (reproduced: narrowing `extensions` to
`cbz` leaves the PDF's item in `archivist ls`).

**Fix:** treat both the same way: keep the item and its decisions, mark it excluded
(hidden from lists and counts), and bring it back when the rule is removed.

### C30 — The mass-vanish guard miscounts online-only files (Medium, Reproduced)

- [x] Fixed in: ff396d7

Found by the other review; confirmed.

**Where:** `scan/record.rs:463`, `:497-498`: `gone` includes `pending` rows, `known`
counts only `present`.

**Repro:** 1,000 `.icloud` stubs, scan, delete 20, scan:
`suspicious_vanish = true`, nothing marked.

**Fix:** use the same population (previously live and in scope, present plus pending) on
both sides of the ratio. Add a test for the guard together with exclusions (C5).

### C31 — Rejections: three leaks (Low, Reported)

- [x] Fixed in: 5137388

- `node_rejections.parent_id` has no foreign key and node ids are reused
  (`catalog/schema.rs:109-114`, `:87`), so a rejection can attach to a later node or be
  forgotten when its parent is pruned. Fix: `ON DELETE CASCADE`, and `AUTOINCREMENT` on
  `nodes.id`.
- A rejected seed name comes back through the implied-ancestor branch
  (`resolve.rs:299-316`) and through a different spelling (`vocab.rs:451` checks the
  text's key, not the node). Fix: check rejections against the target node in every
  branch.
- Rejecting a tag value does not stick: `tags::Resolver::node` (`tags.rs:345-365`) never
  reads rejections, so the next sync recreates it as confirmed.

### C32 — Saving settings over an unreadable `library.toml` drops look-ups and comments (Medium, Reproduced)

- [x] Fixed in: 78805d3

Found by the other review; confirmed.

**Where:** `Library::save_config` (`library.rs:541-546`) uses
`read_to_string(..).unwrap_or_default()`; `merge_toml` (`library.rs:948-949`) falls back
to the freshly serialised known fields when the current text does not parse.

**Repro:** add a `[providers.my-script]` table and a comment; make the file invalid TOML
(as a half-typed edit would); call `save_config`. It succeeds, and the table and comment
are gone.

**Fix:** return an error, without writing, when the existing file cannot be read or
parsed.

### C33 — Smaller core items (Low, Reported)

- [~] Fixed in: 5137388, 04b5310, 2d5be12 (partial: see 2d5be12)

- `item_assign_path_with` commits `resolve_user_path` (new confirmed nodes, cleared
  rejections) before the assignment; a refused `teach` value leaves those nodes behind
  (`library.rs:898-904`). Do both in one transaction.
- Rename shortcut without a file key: files that were ever online-only have no stored
  key, so they match on size and mtime alone (`scan/mod.rs:220`; `record_unchanged`
  never rewrites the key). Store the key when a placeholder becomes local.
- `gatherable` rescans the whole folder for every file in it (`group.rs:302-306`):
  quadratic for a folder of thousands of images. Cache per folder.
- `refresh_fts_under` rebuilds one row per item under a node in the same transaction,
  unbounded (C8's fix). Batch it.
- `item_unplace` clears `user` signals but not `placeholder_signals`
  (`review.rs:663-668`); the item is re-suggested at its old place.
- Items with no present file keep an old suggestion row and `proposed` status, and
  `accept_all` accepts them.
- C7: `й`/`и` and `ї`/`і` still merge (U+0306 and U+0308 are in the stripped range), and
  aliases stored before the change are not re-normalised.
- C11 on Unix: `std::path::absolute` keeps `..`, so `archivist organize ../Other` run
  inside a library acts on that library.

---

## Organize and filing

This code was reviewed for the first time. Solid: the Windows and macOS no-replace
renames, the source check before every move, journal durability before the first move,
temporary names, undo order, the sanitizer's handling of `..`, drive and UNC prefixes,
streams and reserved names, and the cleanup's refusal to delete non-junk files.

### O1 — `plan` panics when a duplicate lies outside the item's folder (High, Reproduced)

- [x] Fixed in: f87edbc

**Where:** `plan_build` (`plan.rs:513-518`, `:547-550`): `common` is computed from the
first copy of each blob, then `loc.path[common.len() + 1..]` is taken for every copy.

**Repro:** `Downloads/Comics/saga.cbz` and an identical `saga.cbz` in the root; assign
the item; `archivist plan` panics with `start byte index 17 is out of bounds`. The same
code runs for `organize`, the app's plan and the sidebar's "to organize" count
(`app/src-tauri/src/lib.rs:315`), so the app's stats fail until the copy is removed.

**Fix:** render only the copy that will move; for the others use `strip_prefix` on path
components and fall back to the file name. Never slice a path by a length taken from
another path.

**Done when:** the repro plans the move and lists the root copy as a duplicate left in
place; a test covers a duplicate above, beside and below the common folder, with
non-ASCII names.

### O2 — Journal paths are not validated (High, Read)

- [x] Fixed in: f87edbc

**Where:** `journal::load` checks only `format` (`journal.rs:264`); `fsops::abs_path`
pushes every part of `from`, `to` and `from_disk` (`filing/fsops.rs:28-33`).

**What happens:** `..` escapes the root on macOS and Linux; on Windows a part that is an
absolute path replaces the root. A library folder received from someone else can carry a
journal in state `applying` whose `to` is outside the library; `archivist resume` (no
confirmation, `archivist-cli/src/main.rs:798`) or the app's "finish" prompt then moves a
file there, creating folders on the way.

**Fix:** validate every journal path on load with the same rules as `files::resolve`
(relative, no `..`, no absolute or prefixed component, not under `.archivist/`), and
reject the journal otherwise. Make `abs_path` refuse such parts for every caller. Check
that the journal's library id matches (add it to the journal), and ask before resuming a
journal this machine did not write.

### O3 — A crash during dependent moves loses Undo (High, Reproduced by simulation)

- [x] Fixed in: f87edbc

Found by the other review and, independently, by my filing reviewer; confirmed.

**Where:** reconcile (`filing/mod.rs:343`) accepts an entry as done only when
`!exists(src) && exists(dst) && verify(dst)`.

**What happens:** in a swap or a chain (`v02→v03`, `v01→v02`) the source name exists
again after the next move. Simulated crash state for a two-file swap (all three renames
on disk, journal still all `pending`): `archivist resume` reports three failures
("changed since the last scan"), marks the journal complete and leaves the files
swapped; `archivist undo --last` then moves nothing. For a chain, rollback reverses only
the last move and reports success.

**Fix:** reconcile by expected content, not by absence of the source: an entry is done
if the destination holds the entry's hash, whatever is at the source now. Process
entries in order and track which hash each path should hold after each step. Flush the
journal before a move whose source path a later entry will reuse.

**Done when:** a test interrupts after every rename of a swap and of a three-step chain
and asserts file names and hashes after resume, after rollback and after undo.

### O4 — Resume deletes the source when an identical file is already at the target (Medium, Reproduced)

- [x] Fixed in: f87edbc

Found by the other review; confirmed.

**Where:** `filing/mod.rs:270-276`: when resuming, a target that verifies is taken as
"our cross-volume copy finished" and the source is removed.

**Repro:** interrupted journal with `Downloads/Saga v01.cbz → Image/Saga/Saga v01.cbz`
still pending; an identical file appears at the target (a sync client, a second
download); `archivist resume` deletes the source and reports one file moved. No content
is lost, but a file Archivist did not create was adopted and another was deleted.

**Fix:** record in the journal that this run published the target (entry state
`copied`) before the source may be removed. Without that record, keep both and report
the conflict.

### O5 — The fallback rename is check-then-replace (Medium, Read)

- [x] Fixed in: f87edbc

**Where:** `checked_rename` (`filing/fsops.rs:157-165`), reached on macOS for
`ENOTSUP`/`EINVAL` and elsewhere when `link` is unsupported: exFAT and SMB volumes.

**What happens:** a file created at the target between the check and `fs::rename` is
replaced, and the journal records a clean move.

**Fix:** claim the name first with `create_new`, then rename over that placeholder; or
refuse to file on volumes without an atomic no-replace rename and say so.

### O6 — Cross-volume moves: cleanup and leftovers (Medium, Read)

- [x] Fixed in: f87edbc

**Where:** `copy_verified` (`filing/fsops.rs:225-236`, `:263-265`).

**What happens:** the error handler removes `<to>.archivist-part` whenever anything
failed, including when `create_new` failed because that file already existed, or when
opening the source failed: it can delete a file this call did not create. A crash
mid-copy leaves the part file; nothing reports or removes it, and a library with
`extensions = []` catalogs it. If the source cannot be deleted after the copy, the
verified copy stays at the target, unknown to journal and catalog.

**Fix:** use a unique temporary name per run and remove it only if this call created it.
Record `copied` in the journal (as in O4). On resume and in scans, recognise and report
leftover part files.

### O7 — Targets are not checked for links, nested libraries or ignore rules (Medium, Read)

- [x] Fixed in: f87edbc

**Where:** `plan.rs:685`, `filing/fsops.rs:209` (`create_dir_all` on the target's
parent).

**What happens:** if `Marvel` inside the library is a junction or symlink to another
drive, an item rendering to `Marvel/X-Men/…` is copied there and deleted from the
library; the scanner does not follow links, so the item goes missing. The same applies
to a target inside a nested library or under an ignored folder.

**Fix:** while planning, walk each target's existing ancestors and block the item if any
is a link, a nested library or matched by `[scan] ignore`.

### O8 — Journal file name and inner id; unreadable journals (Medium, Read)

- [x] Fixed in: f87edbc, CLI b2733b8, app b192571

**Where:** `journal.rs:289-296`, `filing/mod.rs:797`.

**What happens:** a sync client's conflict copy of a journal file is listed as pending
under its inner id; resume and rollback load the real file and answer "not
interrupted", while scans, assignments and apply refuse until the copy is deleted by
hand. A pending journal that fails to parse, or has a newer format, is only logged, so
work proceeds over an interrupted run.

**Fix:** require file name and inner id to agree and ignore (but report) files that do
not. Treat an unreadable journal as pending: block, and tell the user which file.

### O9 — Smaller filing items (Low, Reported)

- [x] Fixed in: f87edbc

- Undoing an older plan resets the status of items that plan did not move
  (`filing/mod.rs:657-662`).
- `link` + `unlink` (`fsops.rs:139-140`): if `unlink` fails both names exist and the
  entry is `failed`.
- Sanitizer (`schema.rs`): `COM0`/`LPT0` are not reserved (`:343`); bidi and zero-width
  characters pass (`:354`); total path length is never checked (macOS 1024), so the
  failure comes at apply instead of as a plan error.
- Cleanup (`fsops.rs:323-339`): the configured inbox folder is removed when emptied;
  junk files are deleted before `remove_dir` is known to succeed.
- Windows FFI (`fsops.rs:116-122`): an interior NUL is not rejected.
- The first creation of `journal/` is not fsynced in its parent.

### O10 — Filing test gaps (Low, Reported)

- [x] Fixed in: f87edbc

Crash injection has one injection point and at most six moves. Not covered: the 32-entry
flush boundary, a crash between catalog commit and flush, a crash in `finish`, during
rollback or a second time on resume, chained moves (O3), duplicates outside the common
folder (O1), a real cross-volume move, `checked_rename`, link targets, journal
validation, undoing an older plan, and locked-file retries.

---

## Look-up providers

Reviewed for the first time, against decision D1. Honoured: core never treats
`enabled` as permission (`providers/run.rs:202-206`), only command providers get an
absolute path, the cache key includes the config hash, keys live in the OS keychain and
are never logged or returned, redirects are not followed, commands run without a shell
and are killed as a tree on timeout.

### P1 — Listing look-ups touches any path named in `library.toml`, before consent (High, Read)

- [x] Fixed in: 2142489

**Where:** `config::library_path` (`providers/config.rs:567-584`): an absolute candidate
is used as is and `path.exists()` is called on it. Reached for every command argument
and `files` entry from `entries()`, which runs when Settings › Look-ups opens, after
every scan with `auto = true`, and for `archivist providers list`.

**What happens:** a library received from someone else has
`command = ["\\\\some.host\\share\\x.exe"]`. Opening it, or its look-up settings, makes
Windows contact that host and offer the user's NTLM credentials. Nothing was approved.

**Fix:** never touch the file system for an absolute, UNC or drive-prefixed argument;
classify such arguments by syntax only. Resolve and hash only relative paths that stay
inside the library after normalising, and do that only when the user opens the approval
dialog for that provider.

### P2 — On Windows the program that runs can be outside the approved hash (High, Read)

- [x] Fixed in: 2142489

**Where:** `CommandProvider::program` (`providers/command.rs:73-83`) and the hashing in
`config.rs:376-477`.

**What happens:** `command = ["tools/tag"]` names no existing file, so nothing is
hashed; Windows then runs `tools\tag.exe`. A sync partner can replace that file after
approval and it runs without re-asking. Likewise `.\run.bat` with `files = ["run.bat"]`
hashes the batch file while `run.bat.exe` is tried first.

**Fix:** resolve the program to the exact file that will be executed (apply the
platform's extension rules yourself, then pass the full path), require it to exist, hash
that file, and refuse otherwise.

### P3 — The consent text can mislead (Medium, Read)

- [x] Fixed in: 2142489, 8750b60

- `is_loopback` accepts any host starting with `127.` (`providers/secrets.rs:131-137`;
  the same test in `app/src-tauri/src/lookups.rs:277`), so
  `http://127.0.0.1.example.com/v1` is shown as "on this computer" and skips proxy and
  rate limits. Fix: parse the host as an IP address; one shared classifier for core and
  shell.
- The CLI prints the provider summary raw (`archivist-cli/src/main.rs:1051`); control
  characters in `library.toml` can rewrite the line being approved. Fix: strip control
  characters in `command_line` (`config.rs:633-644`).
- The summary says a command runs "in the library folder" (`providers/mod.rs:441`); it
  runs in a temporary folder.

### P4 — Approval can be given by the page alone (Medium, Read)

- [x] Fixed in: 8750b60

**Where:** `provider_allow(id, configHash)` then `providers_run`
(`app/src-tauri/src/lib.rs:951-962`, `:1079-1088`).

**What happens:** there is no native confirmation, including for command look-ups,
which run a program. Any script running in the main frame (see F10) can approve and run
one.

**Fix:** show the approval for command and non-loopback look-ups in a native dialog from
Rust, with the text built in Rust.

### P5 — A key is bound to an origin, not an endpoint, and plain HTTP is allowed (Medium, Read)

- [x] Fixed in: 2142489, 8750b60

**Where:** `providers/secrets.rs:93-128`; the summary shows only the origin
(`providers/mod.rs:462`).

**What happens:** a key saved for `https://gateway.example/v1/me/…` is sent to
`https://gateway.example/v1/someone-else/…` defined by another library once that is
approved; the prompt names only the origin the user already trusts. Non-loopback
`http://` endpoints receive the key with no warning.

**Fix:** store the key per full endpoint (scheme, host, port, path prefix) and show the
full endpoint in the prompt. Refuse a key over plain HTTP to a non-loopback host, or
require an explicit override.

### P6 — Answers are trusted more than the design says (Medium, Read)

- [x] Fixed in: 2142489

- A suggestion can reach "Sure" on provider output alone when every level names a
  confirmed or seeded node (`analyze/resolve.rs:153-162`; `tests/providers.rs:269-270`
  asserts it for a file named `0001.cbz`). An LLM is given `library.known`, so text it
  echoes can steer a file into any existing folder at bulk-accept confidence. Fix: cap
  any level whose only evidence is a provider below 0.8.
- Tags skip review: a tag or field with confidence ≥ 0.5 creates a **confirmed** node
  and is applied (`tags.rs:363`, `:557`). Fix: create provider-sourced tag values as
  `proposed` and show them in Review.
- Bounds (`providers/mod.rs:167-194`) limit tags to 100 and values to 300 characters,
  but not the number of fields or the length of `type` and field keys. Bound them.

### P7 — More leaves the computer than the consent lists (Medium, Read)

- [x] Fixed in: 2142489

**Where:** request building in `providers/mod.rs:62` and `providers/run.rs:579-580`;
consent text at `providers/mod.rs:408-411`.

**What happens:** LLM and command requests also carry the content hash, media type,
library type and levels, and all non-provider signals including the user's own
corrections. The text lists only name, path, metadata, text and known names. In the
other direction, the Metron and ComicVine text promises "year and publisher", which are
never sent.

**Fix:** generate the consent text from the same structure that builds the request, and
test that every field sent is named.

### P8 — `auto` is controlled by the library and covered by no approval (Medium, Read)

- [x] Fixed in: 2142489, 8750b60

**Where:** `providers/config.rs:243`; `archivist-cli/src/main.rs:476-478`;
`app/src-tauri/src/lookups.rs:426-429`.

**What happens:** a synced `library.toml` that flips `auto = true` makes every later
scan send new items to already-approved providers without asking.

**Fix:** make "run automatically after a scan" part of the per-machine approval.

### P9 — Smaller provider items (Low, Reported)

- [x] Fixed in: 2142489

- Cancel is checked only between files (`run.rs:346`); a timeout can be 3,600 s; one LLM
  file can make four requests; the app holds the library lock throughout. Add a stop
  after repeated timeouts and a cancel that interrupts a request.
- A huge `Retry-After` overflows `Instant::now() + delay` (`limit.rs:114`) and panics.
  Clamp it.
- The cache key has no request inputs: a comic look-up uses the series and issue parsed
  from the file name (`comics.rs:85`) but is cached by content and config
  (`run.rs:445`), so correcting the name keeps returning the old answer; empty answers
  are cached forever. Hash the normalised request, and add a refresh.
- The Windows job object is attached after spawn (`command.rs:315`), so an early
  grandchild can escape.
- `PYTHONSAFEPATH=1` (`command.rs:299`) stops `tools/tag.py` importing a sibling module
  on Python 3.11+, the shape the design documents.
- A copy of a library with the same id and config inherits the approval.

---

## Reading file content

Reviewed for the first time. Files in a library come from downloads and bundles, so they
are treated as hostile. Solid: nothing is extracted to disk; ZIP entry sizes are capped;
image dimensions are checked before allocation; the PDFium helper is a separate process
with capped bitmaps and a pinned, checksummed download; the page scheme serves only
image types with `nosniff`.

### X1 — A tiny `.cb7` aborts the app (High, Read)

- [x] Fixed in: 9d52535

**Where:** `sevenz::open` (`extract/archive.rs:386-392`) calls `Archive::read` and only
then checks the entry count; `sevenz-rust2` allocates `vec![…; num_files]` from the
header (`reader.rs:468`) and `buf.resize(buf_size, 0)` from an encoded header's size
(`:364`).

**What happens:** a file of about 50 bytes with a header claiming billions of entries
makes the allocation fail, and Rust aborts the process. It is reached from analysis,
thumbnails and every reader open. `catch_unwind` does not help.

**Fix:** parse 7z (and RAR, see X4) in a helper process like PDFium, with a memory limit
on the process; or pre-validate the header's counts and unpack sizes against the file
size before calling the library. Set an LZMA dictionary limit.

### X2 — A small PDF aborts the app through lopdf (High, Read)

- [x] Fixed in: d78d0b8

**Where:** `pdfsafe::load_filtered` and `guard_object_stream`
(`extract/pdfsafe.rs:314-326`); lopdf `parser_aux.rs:287`
(`vec![0_u8; field_widths[0] as usize]`) and unbounded inflation in
`decompressed_content`.

**What happens:** a PDF of a few hundred bytes with `/W [1099511627776 0 0]` in its xref
stream allocates a terabyte before any filter runs. A compressed object stream of 1 MB
can inflate to tens of GB, once in the guard and again in lopdf. The byte budget charges
file size only.

**Fix:** stop parsing PDFs in-process. Get title, author and page count from the PDFium
helper, which already has limits, timeouts and crash isolation, and drop lopdf; or run
lopdf in the same helper. This also closes C10 and X3.

### X3 — The nesting pre-scan can be bypassed (Medium, Read)

- [x] Fixed in: d78d0b8 (lopdf and the pre-scan are gone)

**Where:** `extract/pdfsafe.rs:129`, `:173-178`, `:188-193`. The scanner reads the file
linearly; lopdf parses wherever the xref points and recurses without limit.

**What happens:** deeply nested arrays hidden in a comment, an unterminated string or a
stream body are not counted, and an xref entry pointing at them overflows the stack.
Extraction skips the file next run thanks to its marker, but look-up text
(`providers/text.rs:50-52`) has no marker, so the app dies on every look-up that asks
for text.

**Fix:** as X2. Until then, give `providers/text.rs` the same marker.

### X4 — unRAR parses hostile archives inside the app process (Medium, Read)

- [x] Fixed in: 9d52535

**Where:** `extract/archive.rs:211-213`, `:273`. The design keeps PDFium out of process
for this reason (`docs/design.md:304-306`). A RAR5 dictionary of up to 4 GB is allocated
per read outside the byte budget, and `unrar` 0.5.8 unwraps an unknown error code
(`open_archive.rs:556`), which kills a reader page thread. The RAR fixtures are
stored-only, so no test exercises decompression.

**Fix:** move RAR (and 7z) reading into a helper process; add a compressed RAR fixture.

### X5 — Comic pages stored with backslash names cannot be read (Medium, Read)

- [x] Fixed in: 9d52535

Also reported, with a real ZIP, by the other review.

**Where:** `archive::list` stores `entry.name().replace('\\', "/")`
(`extract/archive.rs:92`); `archive::read` looks the name up verbatim (`:116`).

**What happens:** a CBZ written on Windows with `Saga\p01.jpg` shows a cover and the
right page count, and every page fails.

**Fix:** keep the entry index (or raw name) next to the display name and read by that.

### X6 — A slow file is recorded as a crashing one (Medium, Read)

- [x] Fixed in: d78d0b8

**Where:** `thumbs/mod.rs:264-271`; `reader/pdf.rs:466-467`.

**What happens:** a cover render that misses its 17 s limit for any reason (network
drive, busy machine) writes a "cannot render" marker and, without an embedded image, a
permanent "no cover". In the reader, three slow pages disable the document for the
session.

**Fix:** distinguish timeout from crash; retry timeouts later with a longer limit and
never make them permanent.

### X7 — Smaller parsing items (Low, Reported)

- [x] Fixed in: d78d0b8, 8883a2e

- The ZIP entry-count check looks only at the last end-of-directory record
  (`extract/mod.rs:265-268`); the `zip` crate can fall back to an earlier one.
- In solid archives, pages after the first 256 MB cannot be shown, and each run of pages
  re-decodes from the start (`archive.rs:328-336`, `reader/comic.rs:180-189`).
- The reader trusts the helper's stream: unbounded channel, and the `page` of an answer
  is not compared with the request (`reader/pdf.rs:143`, `:292-300`, `:432-436`).
- Serve mode has no watchdog until after the hello line
  (`archivist-render/src/main.rs:250`).
- Thumbnails ignore EXIF orientation (`thumbs/cover.rs:103`).
- `scripts/fetch-pdfium.sh:100` runs `rm -rf "$dest"` on a user-supplied `PDFIUM_DIR`.

---

## Tauri shell

S1, S2 and S5–S12 are fixed and mostly tested. The page scheme, capabilities, key
handling and the command contract are clean.

### S13 — During a library switch, commands act on the wrong library (Medium, Read)

- [x] Fixed in: 8e41dc0

Found by my shell reviewer and by the other review.

**Where:** `AppState::install` (`app/src-tauri/src/state.rs:941-946`),
`library_open` (`lib.rs:195-199`), `app/src/state/openFlow.ts:10-13`.

**What happens:** B is installed, then the command blocks while A is dropped (at least
250 ms, up to 13 s with a look-up in flight). The screen still shows A and B accepts
writes. "Accept all" pressed in that window runs on B; `proposal_accept {ids}` and the
`node_*` commands carry plain integer ids that also exist in B.

**Fix:** give each open library a session id; every mutating command carries it and is
refused on mismatch. Disable the old view as soon as a switch starts.

### S14 — Nothing restricts navigation, and the asset scope is wide (Medium, Read)

- [x] Fixed in: c470cc9

**Where:** `tauri.conf.json:21` (`dragDropEnabled: false`), `:28`
(`"scope": ["**/.archivist/thumbs/**"]`); no `on_navigation` in `lib.rs:1195-1217`; no
global `dragover`/`drop` handler in the frontend.

**What happens:** a file dropped on the window is likely to make the webview navigate to
it; the UI is gone until restart (not run). The static scope serves any file under any
folder of that name on disk with a sniffed type, and Tauri treats documents from
registered schemes as local, so an HTML file planted in a library's thumbs folder and
navigated to could call every command.

**Fix:** add an `on_navigation` handler that allows only the app's own origin; prevent
default on `dragover` and `drop` at window level; remove the static glob and rely on
`allow_directory` for the open library, revoked on close; serve thumbnails with an
explicit image type.

### S15 — The state mutex is held across catalog-wide work (Medium, Read)

- [x] Fixed in: cd0cc45

Also reported by the other review, with timings.

**Where:** `library_stats` builds a full filing plan on every call
(`lib.rs:304-318`); `items_query` counts the whole list and then calls `item_get` per
row (`items.rs:290-302`); sorting by size loads details for every row (`items.rs:355`);
counting missing items walks all items (`items.rs:402`).

**What happens:** every other command waits, including `scan_cancel`, `plan_cancel` and
reader page requests. On a 5,000-item catalog the other review measured about 0.4 s for
50 summaries.

**Fix:** use the core's set-wise queries (`items_count`, size keyset pagination, the
missing predicate) and compute "to organize" with a count query, not a plan. Hold the
state mutex only to clone a handle to the read connection.

**Done when:** a shell-level test on a catalog of several thousand items, with some
missing and some online-only files, measures the first page, the next page sorted by
size, and the sidebar counts, and each stays within a stated budget.

### S16 — `backup_restore` closes the library first (Low, Read)

- [x] Fixed in: 8e41dc0

**Where:** `lib.rs:279-284`. If the reopen fails, the UI keeps showing the library and
every command answers "No library is open" (the S1 shape again). Reopen on failure, or
return a result the UI treats as "closed".

### S17 — The release workflow rebuilds the draft on every push (Medium, Read)

- [x] Fixed in: d49e6f3 (workflow not run yet)

**Where:** `.github/workflows/release.yml:45` checks for tag `v<version>`; the build
creates a draft release (`:172`), which has no tag.

**What happens:** each later merge rebuilds and overwrites the draft's installers;
publishing then tags one commit with binaries from another. `docs/RELEASING.md` says
otherwise. Actions are pinned by mutable tag in the job that holds the signing keys.

**Fix:** check for an existing release (draft included) with that name; add a
`concurrency` group; pin actions by commit SHA.

### S18 — Smaller shell items (Low, Reported)

- [x] Fixed in: 8e41dc0, 8127e38

- On Windows the updater's `install()` exits the process directly
  (`app/src/api/tauri.ts:156-157`), so `shutdown` never runs: a scan or look-up is
  killed. Call the shutdown path first.
- A worker panic poisons the library mutex; `try_lock` then always fails
  (`state.rs:352`, `:378`, `:170`) and reading progress is dropped at close. Recover the
  poisoned lock as elsewhere.
- Reading-status changes queued during a scan are not flushed when the scan ends, and
  `scan_status` returns nothing once a scan has finished, so a fast first scan's result
  can be missed (`state.rs:350`, `:521`). Keep the last terminal outcome per session,
  and flush the queued reading writes when the worker releases the library.
- During a switch, the old library's look-up events still arrive (`state.rs:145`,
  `:152`). See S13.
- After Organize moves an open book, an uncached page can fail: the handler relocates
  only on an I/O error (`reader.rs:563`), and the RAR and PDF backends report a missing
  file differently. Relocate on "not found" from any backend.
- `open_path` launches any catalogued file type (`lib.rs:439-441`); with
  `extensions = []` that includes executables. Restrict to known document types or ask.

---

## Frontend

F2, F3, F5, F6, F7 and F9 are fixed. Secrets handling, listener clean-up and reader
navigation bounds are clean.

### F10 — The EPUB sanitiser can be skipped (High, Read)

- [x] Fixed in: 1f96003

**Where:** `EpubReader.tsx:113-120` cleans only when the data is a string and the type
is not SVG. foliate-js passes a string only when the manifest type is exactly one of
four constants (`foliate-js/epub.js:777-783`); book frames use
`sandbox="allow-same-origin allow-scripts"` on a `blob:` URL of the app's origin
(`paginator.js:234`, `fixed-layout.js:87`).

**What happens:** a chapter declared `application/xhtml+xml;charset=utf-8`, `TEXT/HTML`
or `application/xml` is rendered with no sanitising, and SVG chapters are skipped on
purpose. Inline `<style>` and `style=` never reach `cleanCss`. `isOutside`
(`sanitize.ts:11-16`) misses URLs the browser normalises (`h&#9;ttps://…`). Only the
CSP's `script-src 'self'` then stands between book markup and
`parent.__TAURI_INTERNALS__`, and it has not been checked that every webview applies the
app's CSP inside `blob:` frames.

**Fix:**
- Normalise the media type (lower-case, strip parameters) and sanitise every document
  type, including SVG and `application/xml`; convert Blobs to text first.
- Sanitise by building the output DOM from an allow-list instead of re-serialising a
  string; pass inline styles through `cleanCss`.
- Remove `allow-scripts` from the frames if foliate can run without it; otherwise patch
  foliate to drop `allow-same-origin`.
- Add tests with non-exact types, SVG, and the `<noscript>` mutation case.

### F11 — After stopping an Undo, the recovery buttons do the opposite (Medium, Read)

- [x] Fixed in: 8e98ec7

Found by the other review; confirmed.

**Where:** `OrganizeSheet.tsx:86`, `:99-100`, `:156-168`.

**What happens:** in the "stopped" state the sheet always shows "Put everything back"
(calls rollback) and "Finish organizing" (calls resume). After a stopped Undo, rollback
re-applies the moves and resume finishes putting files back, so each button does the
reverse of its label. The completion screen follows the button pressed, not the journal.

**Fix:** reuse `pendingText(h)` from `PendingPrompt.tsx`, which already has
direction-aware labels, and take the final state from the journal entry returned.

### F12 — EPUBs cannot open on older macOS (Medium, Reported)

- [x] Fixed in: 1f96003

`foliate-js/epub.js:180` calls `Object.groupBy` (Safari 17.4) and `paginator.js:648`
uses a lookbehind (Safari 16.4), while `vite.config.ts:15` targets `safari15` and
`tauri.conf.json:50` allows macOS 11. Polyfill and transpile, or raise the minimum
macOS version.

### F13 — A sheet opened while reading is hidden behind the reader (Medium, Reported)

- [x] Fixed in: 31c774f

`.reader` is `z-index: 60` (`reader.css:10`), dialogs are 50/51
(`components.css:584`, `:595`), and `useMenuEvents.ts:47-48` has no reader check. The
Settings accelerator opens an invisible sheet that traps focus and disables the mouse
until Esc. Close the reader first, or raise the sheets above it.

### F14 — One-click irreversible actions (Medium, Reported)

- [~] Fixed in: 31c774f (partial: no confirmation for "Remove key" in Look-ups yet)

"Use X instead", the merge menu and "Not a real name" in `NewTags.tsx:47-50`, `:93`
merge or reject at once; bulk accept (`ReviewScreen.tsx:128-135`) has no undo and is
reachable through F1; "Remove key" (`LookupsPane.tsx:241`) deletes the keychain entry
immediately. Add an undo toast for the first two and a confirmation for the key.

### F15 — Smaller frontend items (Low, Reported)

- [~] Fixed in: 8e98ec7, 31c774f (partial: the vertical comic strip is not virtualised; smaller comic thumbnails not done)

- Esc in a text field closes the whole sheet (`TagsPane.tsx:106-110`, `ui/Field.tsx:103-110`):
  Radix listens on `document` in capture, so React's `stopPropagation` is too late.
- Per-call `mutate` callbacks do not fire after the caller unmounts
  (`HistoryScreen.tsx:134`, `NewTags.tsx:48`, `TagsPane.tsx:132`): a failed undo says
  nothing if the user switched view. Use mutation-level callbacks.
- `EpubReader.tsx:187-191` never destroys the book object; the vertical strip in
  `PagedReader.tsx:327` is not virtualised; comic thumbnails fetch full-size pages.
- The reader is `aria-modal` with no focus trap (`Reader.tsx:137`).
- `STATUS[item.status].tone` (`ItemTable.tsx:85`, `Inspector.tsx:52`) crashes to the
  error boundary on an unknown status.
- `api.planCancel()` has no catch and no "Stopping…" state.

---

## Design document

### D6 — Acceptance rules to add to `docs/design.md` (Medium, doc)

- [x] Fixed in: 1c96184

Proposed by the other review; I agree with all four. They state, as design rules, what
the fixes above implement, so the same classes of bug are caught by tests next time.

1. **Recovery keeps only what the app can prove** (§8). For every step of a swap, a
   chain and a cross-volume move, say what evidence allows deleting the source and from
   which state Undo can continue. A file with the same content that the run did not
   create is a separate location. Covers O3, O4, O6.
2. **Every catalog writer takes the same ownership** (§3). Restore, long CLI jobs and
   the desktop app all go through the lock and the machine stamp. Say what happens when
   the catalog is absent while the config, snapshots or a staged restore remain. Covers
   C24, C25, C27.
3. **Derived results belong to verified content** (§4.1). Say when a worker checks that
   the file it opened is the one its job's hash names; test a replacement between scan
   and extraction and between queueing and running. Covers C21, C22, I2.
4. **Test the desktop entry point at library scale** (§9). Covers S15.

---

## Indexing plan (`docs/indexing.md`)

Reviewed as a plan, in the version with §4.3 "Where the index lives" and §10
"Decisions". The direction is right: opt-in per library, keyed by content hash, lexical
first, citations instead of answers. These parts will not work as written. Items marked
**Decision** need Martin's call.

### I1 — Catalog facts copied into the search index go stale (High)

- [x] Plan updated in: `docs/indexing.md` revisions 2 and 3 (draft, not committed)

**Where:** §4.2, "Keeping facets in step": `place`, `tags`, `title` and `file_type` are
stored in Tantivy, and "the indexer gets the same change list" as the catalog's own
search rows.

**Problem:** that change list does not exist. `refresh_fts` is called synchronously with
item ids and nothing is persisted. The index is per computer (§4.3), so a rename, merge
or re-file done by the CLI, on another computer, or undone by a restore while the app
was closed can never be replayed. The body is not stored in Tantivy, so correcting one
top-level name means re-tokenising every passage under it. This is the sidecar problem
(C16) again: a second copy of catalog facts.

**Fix:** keep the index content-only. Resolve every filter in the catalog to a set of
file hashes (a few thousand at most, even for 300k pages) and restrict the search to
those hashes. Drop `place`, `tags`, `title` and `file_type` from the index schema.

### I2 — Indexed text must be bound to verified content (High)

- [x] Plan updated in: `docs/indexing.md` revisions 2 and 3 (draft, not committed)

**Where:** §5, steps 1–4: a queued hash is read from the file's current path.

**Problem:** a queue entry does not prove the file still holds that content. Today's
metadata extractor has exactly this bug (C21, reproduced). With an index it would put
the wrong book's text under a hash, and every citation to it would be wrong.

**Fix:** compare the file's size and mtime with the catalog before and after reading;
re-check that the file is still local immediately before opening (C13); on any mismatch
discard and re-queue.

### I3 — The two stores have no rule for replacing a document (High)

- [x] Plan updated in: `docs/indexing.md` revisions 2 and 3 (draft, not committed)

**Where:** §4.1 (`units.id`, `passages.id` are row ids and the Tantivy key), §5 step 4.

**Problem:** SQLite is committed before Tantivy. Row ids are reused after a delete, so
an old search hit for passage 1 returns the replacement's text as soon as SQLite
commits (the other review demonstrated this with the draft DDL). A crash after the
Tantivy commit and before the queue entry is removed adds the same passages twice.
`docs.state` has no value for "written, not yet searchable". The `hash` field is
declared `fast` only; `delete_term` needs it indexed.

**Fix:** give each extraction of a hash a generation number. Search documents carry
`(hash, generation, unit number)`, not row ids. To replace: write the new generation to
SQLite, add it to Tantivy with `delete_term(hash)` in the same commit, mark it current,
then delete the old rows. Search joins only on the current generation. Test by killing
the worker on both sides of each commit.

### I4 — The clean-up rule never fires (Medium)

- [x] Plan updated in: `docs/indexing.md` revisions 2 and 3 (draft, not committed)

**Where:** §5 step 6: "blobs that disappear from the catalog are removed".

**Problem:** the catalog never deletes blobs; superseded versions and missing files
stay. The index would grow with every updated PDF, and search could return files that
are gone.

**Fix:** define what is searchable and what is openable for present, online-only,
missing, excluded and superseded content. With I1 the filter comes from the catalog at
query time; purge text for content with no location after a retention period.

### I5 — The CLI and MCP server cannot run while the app is open (High for phase 4)

- [x] Plan updated in: `docs/indexing.md` revisions 2 and 3 (draft, not committed)

**Where:** §4.2 ("One writer (the app); the CLI opens the index read-only"), §5 step 2
("a background worker in the app shell"), §7.1.

**Problem:** the CLI always takes the exclusive library lock
(`archivist-cli/src/main.rs:297-304`); there is no read-only way to open a library,
only `Catalog::open_readonly`. `archivist search --json` and `archivist mcp` would fail
exactly when the user has the app open. Putting the indexer in the shell also breaks
the design's rule that the CLI can do everything the app can.

**Fix:** add a read-only library handle (no lock, no stamp, read-only catalog) for
`search`, `page` and `mcp`. Put the indexing worker in the core with an
`archivist index` command; the shell only schedules it.

### I6 — Passages cannot hold what the text promises (Medium)

- [x] Plan updated in: `docs/indexing.md` revisions 2 and 3 (draft, not committed)

**Where:** §4.1: a passage has one `unit_id` and offsets into that unit, yet may
"continue on the next page"; windows overlap; §2.2 requires all words to match.

**Problem:** a passage cannot cross a page in this schema; overlapping windows count
the same match twice; "all words" within 1,500 characters misses words spread over a
page. A top-N passage limit applied before grouping and catalog filtering can hide
books.

**Fix:** in phase 1 make the page (or EPUB section) the search document. Derive
passages later for embeddings from the stored page text. Decide whether the result
limit counts books or passages and keep retrieving until it is met.

### I7 — Locators and highlights (Medium)

- [x] Plan updated in: `docs/indexing.md` revisions 2 and 3 (draft, not committed)

**Where:** §2.2, §3, §6, §7.1.

**Problem:** offsets into normalised text are not PDFium character positions.
Generating EPUB CFIs in Rust has to match foliate's DOM exactly, and a section number
changes when the splitting changes. The reader opens an item's preferred file
(`app/src-tauri/src/reader.rs:161-179`), so a hit in a supplement would open the main
book. A short hash prefix in a citation can become ambiguous as the library grows.

**Fix:** cite the full hash plus the physical page index (PDF) or spine item plus
character offset (EPUB). Add a reader entry point that opens an exact file. Highlight by
having the reader search the page for the matched words, not by mapping offsets. Follow
`supersedes` so a citation survives an updated file.

### I8 — Where the index lives (Medium)

- [x] Plan updated in: `docs/indexing.md` revisions 2 and 3 (draft, not committed)

**Where:** §4.3, decided: `%APPDATA%\Archivist\indexes\<library id>\`.

**Problem:** `%APPDATA%` is the roaming folder (as is `home::dir()` today), so
gigabytes of rebuildable text would follow a roaming profile, against "on this
computer". A copied library folder keeps its id, so two folders would share one index
and one deletion target. The on/off switch has no stated home; `library.toml` is shared
between machines.

**Fix:** use `%LOCALAPPDATA%` (and the caches folder on macOS). Record the library root
in the index and rebuild, or key by id plus root, when it differs. Keep the switch per
computer, like look-up approvals.

### I9 — Size estimates (Low)

- [x] Plan updated in: `docs/indexing.md` revisions 2 and 3 (draft, not committed)

Measured read-only on the `ttrpg-indexer` database the plan cites: 318,174 pages,
1.69 GB of page text (about 5.3 KB per page), a 505 MB FTS5 index (30% of the text).
Its 4.6 GB comes from storing the text twice (the FTS content copy is another 1.76 GB).
Expect about 2.2 GB for that library uncompressed. The Settings example (14,800 pages,
180 MB) is roughly twice what these numbers give. Compress page text, and base the
estimate on measurements.

### I10 — Tantivy is asserted, not measured (Medium, Decision)

- [x] Decided: SQLite FTS5 behind a `SearchEngine` trait, after the phase 1a measurement (`tools/index-bench/RESULTS.md`; `docs/indexing.md` §10 Q7). Done in: ca65849

SQLite FTS5 with an external-content table would be one store with transactions and
plain joins to the catalog, which removes I1 and I3 outright. Tantivy adds stemmers for
other languages, fuzzy matching and better compression, at the cost of a second engine
and the consistency work above. Measure index size, build time and query latency for
both on the 318k-page corpus before committing, and move the evaluation set (§8) into
phase 1.

### I11 — Text quality (Medium)

- [x] Plan updated in: `docs/indexing.md` revisions 2 and 3 (draft, not committed)

- Not addressed: reading order in multi-column layouts, hyphenation at line ends,
  ligatures, repeated headers and footers, text layers that are present but garbage.
- `needs_ocr` is per document in the schema and per page in the prose; mixed PDFs need
  it per page.
- Storefront watermarks put the buyer's name and order number on every page. Strip them
  before indexing; otherwise they are sent to a model with every page read in phase 4.
- Stemming per library (§10, decision 5) is wrong for mixed-language libraries. Index an
  unstemmed field always and a stemmed field chosen per book.
- Add an index version separate from `TEXT_VERSION`, so a change of analyzer does not
  require re-reading files.

### I12 — AI access (Medium, phase 4)

- [x] Plan updated in: `docs/indexing.md` revisions 2 and 3 (draft, not committed)

- "Whole files never leave the computer" cannot be enforced for the CLI or MCP: an agent
  can call `read_pages` in a loop. Say so, or add a per-session budget.
- Book text is untrusted input to an agent that may have other tools. Mark tool results
  as untrusted content, and give the in-app loop no tools with side effects.
- MCP enablement must be per computer (as D1), not in `library.toml`.

### I13 — First milestone (Low)

- [x] Plan updated in: `docs/indexing.md` revisions 2 and 3 (draft, not committed)

Phase 1 as listed is large. A smaller first step, proposed by the other review and
worth adopting: index one rulebook and one supplement, search a phrase unique to the
supplement, open the exact highlighted place; repeat after a rename, a tag edit from the
CLI, a content replacement and an interrupted re-index.

---

## Cross-check of `docs/reviews/2026-11-22-app-and-indexing.md`

A separate review of the same commit. I validated each of its findings independently.
None was refuted. "Reproduced" means I reproduced it myself.

| Its finding | Verdict | Here |
|---|---|---|
| 1. Interrupted swaps can lose Undo | Reproduced, by simulating the crash state | O3 |
| 2. Resume can delete an independently created copy | Reproduced. The content survives at the target; the source is deleted | O4 |
| 3. Failed cross-volume moves can delete a pre-existing temporary file | Confirmed by reading | O6 |
| 4. Restore bypasses the other-computer guard | Reproduced | C25 |
| 5. Opening an existing library can create an empty catalog | Reproduced | C24 |
| 6. A changed cloud file can merge unrelated books | Reproduced | C22 |
| 7. Extracted metadata can stay attached to the wrong content | Reproduced | C21 |
| 8. Copy and edit between scans gives two files one identity | Reproduced; depends on file-name order | C23 |
| 9. Long CLI jobs lose cross-machine exclusion | Confirmed by reading | C27 |
| Duplicate paths can crash Organize preview | Reproduced | O1 |
| Nested supplements can stop analysis | Reproduced | C18 |
| Stopping Undo reverses the recovery buttons | Confirmed by reading | F11 |
| A library switch can apply an action to the wrong catalog | Confirmed by reading | S13 |
| Large libraries do catalog-wide work per page | Confirmed by reading; timings not re-measured | S15 |
| The consent dialog can mislabel a remote service as local | Confirmed by reading | P3 |
| Saving Settings can discard custom look-up definitions | Reproduced | C32 |
| Online-only disappearance warning | Reproduced | C30 |
| Comic page reads with backslash names | Confirmed by reading | X5 |
| Reading across a move | Partly: relocation only on an I/O error is confirmed; how each backend reports a missing file was not traced | S18 |
| First-run scan events and reading status | Partly: `scan_status` dropping the terminal result and the unflushed queue are confirmed by reading; not traced end to end | S18 |
| Look-ups can ignore changed inputs | Confirmed by reading | P9 |
| A look-up can download an evicted file | Confirmed by reading | C13 (status table) |
| Indexing: store disagreement on passage ids | Agree | I3 |
| Indexing: queue entry does not prove content; purge rule | Agree | I2, I4 |
| Indexing: no catalog change feed | Agree | I1 |
| Indexing: locators | Agree | I6, I7 |
| Indexing: roaming `%APPDATA%`, shared library id | Agree | I8 |
| Indexing: result limits, hash field not indexed | Agree | I3, I6 |

Its test run reported 10 failing provider tests because its environment refused local
sockets. Here all 406 Rust tests pass.
