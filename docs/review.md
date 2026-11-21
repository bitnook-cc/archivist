# Review findings — design and implementation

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
