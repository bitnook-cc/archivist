# Archivist — Desktop Rewrite Design

Status: 1.0 (M0–M7 done) · Branch: `tauri-rewrite`

## 1. Goals

Archivist turns any folder into a **library**: a self-contained collection that knows what
it holds, how its contents relate, and where each file belongs.

1. **Create a library in a folder.** The folder gets a config file and a catalog; the
   library stays portable: the folder can be moved, copied and synced and everything
   comes along, but it is opened from one machine at a time (§3).
2. **Analyze contents.** Extract signals from paths, filenames, and embedded metadata.
3. **Build a tag ontology.** Propose typed, hierarchical tags (e.g. *D&D → 5e*) that the
   user reviews and corrects.
4. **Organize by schema.** Each library type defines a hierarchy and a path template;
   Archivist plans moves, previews them, and applies them safely with undo.

Platforms: **macOS and Windows** first-class. Linux is "should build", not a target.

### Non-goals (v1)

- Reading ebooks/comics in-app (open in the system default app; preview first page only).
- Format conversion, OPDS server, multi-user/sync service, web deployment.
- Editing file contents (metadata is written to the catalog, never into files).

## 2. Architecture

```
archivist/                     (repo: bitnook-cc/archivist)
├─ Cargo.toml                  Rust workspace
├─ crates/
│  ├─ archivist-core/          all domain logic, no UI, no Tauri dependency
│  └─ archivist-cli/           thin CLI over core (dev/test/scripting)
├─ app/
│  ├─ src/                     React + TypeScript (Vite)
│  └─ src-tauri/               Tauri 2 shell: commands → core, events → UI
├─ presets/                    built-in library types (comics.toml, ttrpg.toml, …)
└─ docs/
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
| `thumbs`    | cover extraction and cache (§3, Thumbnails) |
| `reader`    | the in-app reader's file side: comic pages, PDF pages through the helper's serve mode, EPUB bytes (§9.1) |
| `tags`      | tag groups (facets), tags with provenance from signals, user edits, facet counts (§4.2) |
| `providers` | `TagProvider` trait, built-in/command/LLM providers, consent, `[providers]` writer, result cache (§7) |
| `home`      | the per-user settings folder (§3, Per-user settings) |
| `cloud`     | download online-only files and free up space (pin/unpin, iCloud), free disk space (§3) |
| `recent`    | recently opened libraries, shared by the app and the CLI (§3) |
| `index`     | search inside books: text store, FTS5 engine, worker, search (§6.6) |

### Key crates

`rusqlite` (bundled, FTS5), `serde` + `toml`, `walkdir`/`ignore`, `blake3` (hashing),
`zip` (CBZ/EPUB), `unrar` (CBR: bindings to the official unRAR C++ source, built by `cc`
with the platform's default compiler; its licence allows extraction only, see
`crates/archivist-core/THIRD-PARTY.md`), `sevenz-rust2` (CB7, pure Rust, no AES),
`quick-xml` (OPF, ComicInfo), `lopdf` (test fixtures only: the app parses no PDF itself),
`pdfium-render` (in the separate `archivist-render` helper only: PDF page covers and
reader pages, PDF details and text with PDFium, §3, §6.5, §9.1), `foliate-js` (the app's EPUB reader, §9.1), `image` (decode, resize, JPEG encode), `flate2` (ZIP inflate), `thiserror`, `tracing`, `uuid`, `rayon` (parallel hashing),
`notify` (inbox watcher), `ureq` (providers: blocking, rustls, no async runtime), `keyring` (provider secrets).

### Tauri boundary

- **Commands** (request/response): `library_create`, `library_open`, `items_query`,
  `item_get`, `ontology_get`, `ontology_edit`, `analysis_start`, `plan_build`,
  `plan_apply`, `plan_undo`, …
- **Events** (core → UI): scan/analysis progress, plan apply progress, filesystem changes.
- Long operations run on a background thread pool and are **cancellable**.
- Types shared with TS: today mirrored by hand (`app/src-tauri/src/dto.rs` ↔
  `app/src/api/types.ts`, checked by the IPC tests); generated bindings via
  `specta`/`tauri-specta` are planned, not in place.
- File access is done only in Rust; the webview never gets filesystem access.

## 3. Library on disk

```
MyComics/
├─ .archivist/
│  ├─ library.toml        human-readable config + schema (source of truth for settings)
│  ├─ catalog.sqlite3     items, files, ontology, assignments, FTS index
│  ├─ journal/            one file per plan; written before any move
│  ├─ backups/            automatic catalog snapshots (`VACUUM INTO`), newest 5 kept
│  ├─ thumbs/             cover cache keyed by content hash (disposable): ab/<hash>-256.jpg
│  ├─ attempts/           "attempting" markers of content extraction (see §6.5)
│  ├─ open-on.json        machine stamp while open: machine id, host, heartbeat
│  └─ lock                OS lock while open: prevents two writers on one machine
├─ Marvel/…
└─ _Inbox/                optional drop folder for new files
```

Decisions:

- **Not a zip.** SQLite needs random access; a zipped DB would be rewritten on every
  change and conflict constantly under sync tools. A zip is used only for
  **export/backup** (`.archivist-backup`).
- **Paths in the catalog are relative** to the library root, stored with `/` separators,
  NFC-normalized.
- **Everything lives in the catalog; snapshots protect it.** There are no sidecar files
  (dropped in review C16). When a library is opened, before any migration, the catalog
  is checked (`PRAGMA quick_check`) and a snapshot is written to `.archivist/backups/`
  with `VACUUM INTO` (never a file copy of a WAL database), unless nothing changed since
  the last one (`meta.change_counter`, bumped once per session that wrote). The newest
  `[backups] keep` (default 5) are kept. `archivist backups` lists them,
  `archivist restore --latest` restores one (also when the catalog no longer opens:
  `Error::CatalogDamaged`; the replaced catalog is moved aside to
  `backups/replaced-<date>-<time>[-n].sqlite3` with its `-wal` or `-journal`, never
  overwriting an earlier one, not deleted), and a scan
  afterwards reconciles the files. A failed snapshot (full disk, a sync client holding a
  file) is a warning on the open (`LibraryWarning::SnapshotFailed`), never a reason not
  to open; leftover `.tmp` files of interrupted snapshots are removed.
  **Opening never creates a catalog** (review C24): only `Library::create` does. When
  `library.toml` is there but the catalog is not (deleted, or a sync client delivered
  the config first), opening fails with `Error::CatalogMissing`, and the app and CLI
  offer the newest snapshot exactly as for a damaged one; starting over with an empty
  catalog is a deliberate choice (`Library::open_new_catalog`, CLI `--new-catalog`).
  Each catalog has a **lineage** (`meta.lineage`, a random id given when it is created)
  carried in its snapshots' names (`catalog-<date>-<time>-<counter>-<lineage>.sqlite3`);
  retention only deletes snapshots of the current lineage, so a new catalog never
  rotates the old one's snapshots out (snapshots from before lineages count as the
  lineage of the catalog that existed then, `meta.lineage_legacy`).
  **Restore takes the same ownership as open** (review C25): the lock, and another
  machine's fresh stamp refuses unless forced; both are held for the whole replacement.
  The staged copy is fsynced, a snapshot of another library is refused
  (`Error::WrongCatalog`), and `restore-pending.json` marks the swap while it runs (the
  old catalog's log files are moved before its main file): an interrupted restore is
  finished or undone on the next open (`LibraryWarning::RestoreRecovered`).
  If the whole `.archivist/` folder is deleted, a new
  scan and analysis recover what the folder structure shows; other decisions (aliases,
  merges, rejections, accepted-but-unfiled items, fields) are lost.
- **One machine at a time.** The `lock` file is an OS lock and only works on one
  machine: it does not travel through Dropbox, OneDrive or iCloud. So an open library
  also keeps `open-on.json` (a separate file, because sync clients cannot upload an
  exclusively locked file): a stable per-installation machine id (generated once, kept
  in the local, non-roaming data folder: `%LOCALAPPDATA%\Archivist` on Windows, so two
  computers sharing a roaming profile do not share it), the host name and a heartbeat.
  A stamp is this machine's only when both the id and the host name match. Every
  writable session refreshes the stamp on a core background thread every minute (the
  CLI included, review C27); an app may also call `Library::heartbeat` or a
  `StampHandle` (`Library::stamp_handle()`, `Send + Sync + Clone`, no library lock
  needed). Every heartbeat reads the stamp first: when another machine's stamp is there,
  or ours vanished after a gap longer than the stale time (this machine slept and
  someone took over and closed meanwhile), the session has lost the library: it never
  writes the stamp again, and every write operation of `Library` fails with
  `Error::TakenOver` (`Library::ensure_owner`). The desktop app's heartbeat notices it
  too: it closes the library there and says calmly "This library was opened on <host>.
  It was closed here to keep it safe." In the app, restoring a backup while another
  computer seems to have the library open offers "Restore anyway", and records that are
  missing altogether offer the latest backup or "Start new, empty records"; an
  interrupted organize another computer started is finished here only after "This
  organize was started on <host>. Finish it here?". After close the handle does nothing,
  so it never brings a removed stamp back. It is written atomically and removed on a
  clean close (unless it is another machine's by then). On open (and restore), a fresh
  stamp of another machine refuses
  (`Error::OpenElsewhere`, naming the host and time) unless the user opens anyway
  (`OpenOptions { force }`, CLI `--force-open`); a stale stamp is taken over. Fresh
  means a heartbeat within 15 minutes (10, plus 5 of tolerated clock difference between
  machines); a heartbeat from the future is fresh only within the same bound.
  `Library::warnings()` reports a sync-folder or network-share location, conflict
  copies of the catalog left by a sync client (`catalog (conflicted copy …).sqlite3`,
  `catalog-HOST.sqlite3`, `catalog (1).sqlite3`), a taken-over stamp and an unclean last
  close. `archivist info` reads without opening for writing (below), so it prints those
  that do not depend on opening: the location and conflict copies. In a sync folder the WAL is checkpointed
  (`TRUNCATE`) on close, so a closed library is one consistent file for the sync client.
- **Acceptance rule: every catalog writer takes the same ownership** (review D6.2). Open,
  restore, every long CLI job (scan, analyze, organize, look-ups, resume) and the
  desktop app all hold the lock for as long as they write and keep the machine stamp
  fresh; every write method checks ownership first (`Library::ensure_owner`) and fails
  with `Error::TakenOver` once another machine has taken over. Partial states never
  create a catalog silently: no catalog but a config means `Error::CatalogMissing`
  (snapshot or a deliberate `open_new_catalog`); snapshots of another library are
  refused; a staged restore (`restore-pending.json`) is finished or undone on the next
  open before anything else touches the catalog. A new writer gets a test that opens the
  library elsewhere (or takes the stamp) while it runs and checks it stops writing.
- **The catalog belongs to its library.** `meta.library_id` must equal the `id` in
  `library.toml`; a catalog copied in from another library is refused
  (`Error::WrongCatalog`), checked before it is snapshotted or migrated (review C26).
- **Reading while the library is open** (indexing §5.5). `ReadOnlyLibrary`
  (`Library::open_read_only`) reads `library.toml` and opens the catalog with
  `Catalog::open_readonly`, and nothing else: no lock, no machine stamp, no snapshot,
  no migration, no journal or restore recovery, and it never creates a catalog. So any
  number of readers work next to the one writer, in any process (WAL: each query sees
  what was committed before it; on a network share the rollback journal makes a query
  wait while a write commits). It is a separate type so it cannot write by
  construction: no `&mut` methods, the `Catalog` is not handed out, only read queries
  (items by filter, items and locations by content hash, stats, duplicates, tree,
  suggestions, history), and the SQLite connection itself is read-only. It refuses
  what only a writing open may fix: a missing catalog (`Error::CatalogMissing`), an
  interrupted restore (`Error::RestorePending`, "finish the restore by opening the
  library in the app"), a catalog at an older schema (`Error::CatalogNeedsUpgrade`,
  "open this library in the app, or with a writing command, first"; a newer one is
  `Error::UnsupportedCatalog`), and another library's catalog (`Error::WrongCatalog`).
  The CLI's `info`, `ls`, `stats`, `dups`, `tree`, `suggestions`, `history`, `search`,
  `page` and `index` (the index worker, §6.6) use it; when the library is free, a refusal that a
  writing open fixes (older schema, interrupted restore, `--new-catalog`) is fixed by
  opening for writing once first, as these commands always did. Every other command
  keeps the lock.
- **Deleting a library** (`Library::delete`, module `delete`; CLI `archivist
  delete-library [dir] [--yes]`; app: File › Delete Library… and Settings › General).
  Archivist forgets the library; the user's files and folders are never touched, and
  afterwards the folder is a plain folder again. It consumes the open library, so it
  holds the lock (the CLI fails while the app has the library open, like every writing
  command). Refused, before anything is deleted: while another computer has the library
  open (a foreign stamp with a fresh heartbeat, `Error::DeleteOpenElsewhere`, or
  `Error::TakenOver` once this session lost it), and while an Organize run is
  interrupted or a journal cannot be read (`Error::DeleteOrganizePending`: "finish or
  undo the interrupted Organize first", since deleting the journal would lose the record
  of half-moved files); `Library::check_delete` asks the same without deleting. Then, in
  this order: (1) the search index on this computer (`index::manage::delete_for`, which
  takes the index lock: `Error::IndexBusy` refuses with nothing deleted), its
  `indexing.json` entry (`index::store::remove_switch`) and this computer's look-up
  approvals for the library (`Approvals::forget_library`); (2) the library is closed:
  catalog connection, stamp and lock go; (3) `.archivist/` is renamed to a unique
  `.archivist-deleting-<random>` beside it, so the folder stops being a library in one
  step (retried for two seconds; if it still fails, `Error::DeleteFailed` and the
  library stays, minus its disposable index); (4) it leaves the recent list; (5) the
  renamed folder is removed best effort, never following a symbolic link or junction (a
  link is removed itself, never what it points to) and never touching anything outside
  it. What a sync client or another program still holds stays and is reported
  (`DeleteReport::leftover`, the path), but the library counts as deleted: the name
  starts with a dot, so a later scan ignores it. The report also gives the bytes freed
  (index, `.archivist`). In the app the confirmation says: "Archivist forgets this
  library: its catalog, tags and places, reading progress, Organize history, backups,
  covers and search index. Your files and folders stay exactly where they are."
  (title "Delete the library “<name>”?", destructive button "Delete Library", focus on
  Cancel). It is refused like other changes while a scan, Organize or look-ups run.
  The shell (`library_delete`) checks first, with the library still open, then stops
  the session exactly as closing does (scan, Organize, look-ups, cloud, thumbnails,
  indexing, reader, heartbeat) and deletes; the Welcome screen follows with "Deleted
  the library “<name>”. Your files are untouched."
- **Nested libraries:** a scan stops at any subfolder containing `.archivist/`.
- **Ignored paths:** `.archivist/`, dotfiles, OS junk (`Thumbs.db`, `.DS_Store`), plus
  user globs in `library.toml`.
- **Online-only files.** In a sync folder some files may be online-only (Dropbox,
  OneDrive "Files On-Demand", iCloud "Optimize storage"). Reading one would download
  it, so a scan never does: it notes the file (§4.1, placeholder items) and the app
  says, calmly and once per change of the number, "42 files are online-only (Dropbox,
  OneDrive or iCloud) and weren't read. Download them to include them."
  (dismissal remembered per library; the `done` scan event carries the count and the
  first 50 paths). The files show as greyed items with a cloud badge until they are
  downloaded. Archivist never downloads on its own: only when the user asks (below,
  or "Open (downloads it)" in the details panel, through the OS). The catalog's
  `present` is only what the last scan saw, and a cloud client may evict a file at any
  time, so every background reader opens files through one helper,
  `cloud::open_local` (or checks with `cloud::ensure_local` right before a reader that
  opens the path itself): it re-checks the placeholder state (Windows attributes, macOS
  `SF_DATALESS`, an iCloud stub) immediately before the open, without opening the file,
  and returns an `io::Error` wrapping `cloud::NotLocal` (`cloud::is_not_local`) for a
  file that is not here (review C13). Scan hashing (and with it filing's verify),
  extraction, covers and look-up excerpts use it; a refused file is skipped and
  retried later, never recorded as unreadable.
- **Download and free up space** (`archivist_core::cloud`, the shell's `cloud.rs`,
  commands `cloud_plan` / `cloud_start` / `cloud_cancel` / `cloud_status`, event
  `cloud://progress`). The user can bring online-only files to this computer and make
  downloaded ones online-only again, always seeing the total size first (placeholders
  report their full size, recorded at scan): "Download (240 MB)" in Details, "Download
  all 42 files (3.8 GB)" in the online-only notice, "Download 12 files (860 MB)" /
  "Free up 2.1 GB" for a selection (Ctrl/⌘-click, Shift-click, Ctrl/⌘+A in grid and
  list). The download confirmation names the free space on the library's drive when
  the download takes more than half of it ("3.8 GB to download, 2.1 GB free on this
  drive"); freeing up asks once more when an item is being read (reading status
  "reading", or open in the reader). Mechanism per platform:
  - *Windows* (Cloud Files API: OneDrive, Dropbox, iCloud for Windows). Support is
    `CfGetSyncRootInfoByPath` succeeding for the file. Download = pin
    (`SetFileAttributesW`: set `FILE_ATTRIBUTE_PINNED`, clear `UNPINNED`, i.e.
    "Always keep on this device", only the settable attributes passed back), then read
    the file once start to end in the background (a data access hydrates it through the
    cloud filter, gives byte progress and works even where a client ignores pins;
    `CfHydratePlaceholder` was not used: it adds nothing over reading for a
    non-provider app). Free up = unpin (`UNPINNED` set, `PINNED` cleared; Explorer's
    "Free up space", `attrib +U -P`); the client dehydrates in its own time and the
    app waits up to two minutes for the files to turn into placeholders
    (`CfDehydratePlaceholder` is meant for the sync provider and is not used).
    *Dropbox* is the exception (checked with version 283): it takes the unpinned mark
    off again within seconds and keeps the content, and `CfDehydratePlaceholder` hangs.
    In its sync root (provider name "Dropbox") freeing up calls Dropbox's own "Make
    online-only" menu command instead (`cloud/dropbox.rs`: its `IExplorerCommand`, by
    class id, up to 100 files per call), which works within a second or two; if that
    can't be called, the mark is set as for the others.
  - *macOS*. iCloud Drive (`isUbiquitousItemAtURL`, or an old `.Name.icloud` stub):
    `startDownloadingUbiquitousItemAtURL:` (then read through, or wait for the stub to
    go) and `evictUbiquitousItemAtURL:` (objc2-foundation, safe bindings). File Provider
    folders (`~/Library/CloudStorage/…`: Dropbox, OneDrive, Google Drive) and other
    dataless files: download by reading them through; freeing up is not available to
    other apps, so Details says "Use “Remove Download” in Finder for files in Dropbox or
    OneDrive."
  - *Elsewhere*: nothing is offered.
  A request runs on its own thread without the library lock (like the thumbnail
  worker), one at a time, one file after another; `cloud://progress` carries files and
  bytes done, the items still waiting and the current item's fraction (the cloud badge
  shows a ring). When it ends, a normal rescan starts as soon as the library is free:
  downloaded placeholders become normal items through the existing hydration path
  (§4.1: same uid, place, tags, reading status; covers and details follow), freed
  files become pending locations of the same item (stat unchanged, so the blob and
  everything on it stay). **Stop**: a download stops after the current 1 MB piece; the
  file being downloaded is unpinned again (made online-only, as it was), finished files
  stay. Freeing up only stops waiting; what was asked for may still be done by the
  client. Closing the library stops a request the same way. Not verified against real
  clients: whether OneDrive and iCloud for Windows honour pin/unpin promptly (no safe
  test sync root was available); the flow is tested with a fake client.

### `library.toml`

```toml
format = 1
id     = "8f1c…"          # uuid, stable across moves
name   = "My Comics"
type   = "comics"         # preset id; schema below may override it

[schema]
levels   = ["publisher", "series"]          # node types forming the folder hierarchy
# tag_levels = ["universe"]                 # levels that are tag groups (§4.2, §8.1)
item     = "volume"                         # what a leaf item is called in the UI
template = "{publisher}/{series}/{series} v{volume:02} ({year}).{ext}"
fallback = "_Unsorted/{original_path}"      # where items with missing levels go

[[folders]]               # additional folders (see below), absent without any
name      = "Movies 2"
path      = "E:\\Films"   # where it was when added: a hint, never used on its own

[organize]
automatic = true          # accept a match by itself when a source that knows says so (§6)

[[organize.folder]]       # a folder with its own scheme (§6): the deepest one decides
path      = "Maps"
scheme    = "keep"        # left as it is: catalogued, never placed or moved

[filing]
mode      = "catalog-only" # files stay where they are | "move": Organize moves them
inbox     = "_Inbox"

[backups]
keep      = 5             # catalog snapshots kept in .archivist/backups/; 0 = off

[scan]
extensions = ["cbz", "cbr", "cb7", "pdf", "epub", "jpg", "jpeg", "png", "gif", "webp"]
ignore     = ["**/Scans in progress/**"]

[providers]                  # tag providers (§7): definitions only. A provider runs only
enabled = ["metron", "llm-local"]        # after *this machine* approved it (§7.3)
auto    = false              # true: the app runs approved providers after a scan

[providers.metron]           # built-in comic look-up; needs a Metron login saved
kind = "metron"              # on this computer (§7.3)

[providers.llm-local]
kind     = "llm"
endpoint = "http://localhost:11434/v1"   # any OpenAI-compatible API
model    = "qwen2.5:14b"
send     = { text_chars = 4000 }         # first 4000 characters of text (PDFs)

[providers.my-script]
kind    = "command"
command = ["python", "tools/tag.py"]      # TagRequest on stdin, TagResponse on stdout
files   = ["lib"]                         # more code it loads (tools/ is covered already)
timeout = 60
```

### Per-user settings

What Archivist keeps about this user account rather than about a library lives in one
folder owned by the core (`archivist_core::home::dir()`), shared by the app and the CLI:

| Platform | Folder |
|----------|--------|
| Windows  | `%APPDATA%\Archivist` |
| macOS    | `~/Library/Application Support/Archivist` |
| Linux    | `$XDG_CONFIG_HOME/archivist` (usually `~/.config/archivist`) |

It holds `provider-approvals.json` (which tag
providers this computer allowed, §7.3) and `recent.json` (recently opened libraries:
`archivist_core::recent::{list, touch, update, remove}`, or a `RecentList` for another
folder; newest first, at most 10, a folder that is no longer a library is dropped, one
that cannot be reached is kept with `available: false`). The CLI touches the list
whenever it opens or creates a library and `archivist recent` lists it (`--forget <dir>`
removes one). `machine-id` (§3, one machine at a time) lives in the local data folder
instead (`%LOCALAPPDATA%\Archivist`, the platform's local data folder elsewhere; an id
from the settings folder of older builds is carried over). The environment variable
`ARCHIVIST_HOME` overrides both folders; the tests
set it (`home::isolate_for_tests`) so they never touch the real one. Window state and
webview storage stay with Tauri. API keys are not here: they live in the OS keychain
(§7.3).

### Thumbnails (M6)

Module `thumbs`. A cover is derived from content, so it is cached by hash:
`.archivist/thumbs/<first 2 hex>/<hash>-256.jpg` and `-512.jpg` (long edge; smaller
images are not enlarged). Both sizes come from one decode (a box filter first for huge
scans, then Lanczos3) and are JPEG, quality 85: the `image` crate's WebP encoder is
lossless only, which makes photographic covers several times larger. A file without a
readable cover gets `<hash>.none` holding `THUMB_VERSION`, so it is not tried again until
the version is bumped. A file that cannot be read (gone, locked, offline: an I/O error
from opening or from inside a reader) caches nothing and is retried. Rendering is
guarded by `<hash>.attempt` (holding `THUMB_VERSION`), written before the reader starts
and removed when it ends: if the process dies mid-parse (a stack overflow aborts it),
the next attempt retries the file alone, and only when that dies too caches "no cover"
instead of crashing again, until `THUMB_VERSION` changes (review C28, §6.5). Threads of this process working on the same file do not
take each other's markers for crashes. Files are written via a unique temp name and a replacing rename,
not synced: the folder is disposable (`Thumbs::clear`, CLI `archivist thumbs --clear`).

- **Sources.** CBZ / ZIP: an image entry named `cover*`, else the first image in natural
  order (`page2` before `page10`), skipping `__MACOSX/` and hidden entries. EPUB: the
  OPF item with `properties="cover-image"`, else the one `<meta name="cover">` names (an
  image, or a cover page to look into), else an image item whose id or file name says
  cover, else the first `<img>`/SVG `<image>` of the first spine document. PDF: page 1
  as drawn by PDFium (below, "Rendering") when a renderer is set, and nothing else: no
  PDF is parsed in the app's process (§6.5), so without the renderer, or when it
  declines or crashes, a PDF has no cover (the UI draws a generated one). Plain
  JPEG/PNG/GIF/WebP files are their own cover. CBR / CB7 (and plain RAR / 7z): the same
  page choice as CBZ, by the container sniffed from the file (a `.cbr` that is a ZIP is
  read as a ZIP), the chosen entry extracted into memory by the archive helper (§6.5).
  Decoded images are turned by their EXIF orientation. `THUMB_VERSION` is 4 (2: CBR /
  CB7; 3: page rendering; 4: PDFs over 200 MB rendered, which an earlier build marked as
  having no cover), so earlier "no cover" files are retried; existing thumbnails are kept.
- **Rendering** (`thumbs::render`, crate `archivist-render`). PDFs are untrusted and
  PDFium (Chrome's PDF engine, C++) is not memory-safe, so it never runs in the app's
  process: a `RenderConfig` (helper executable + PDFium library path, set with
  `Thumbs::with_renderer` / `Library::set_renderer` by the app and the CLI) makes each
  PDF cover a run of the `archivist-render` helper: `--pdfium <lib> --input <pdf>
  --output <png> --size 512 --max-bytes <4 GiB> --timeout 15`. The helper binds PDFium
  with `pdfium-render` (`Pdfium::bind_to_library`, feature `pdfium_8125`), opens the file
  with `load_pdf_from_file` — a seekable reader over the open file
  (`FPDF_LoadCustomDocument`), so PDFium reads only the cross-reference table and the
  objects of the pages it draws, never the whole file into memory — draws page 1 on white with its long edge at `--size` (aspect kept,
  at most 2048 px a side) and writes a PNG; exit 0 = written, 3 no pages, 4 needs a
  password, 5 PDFium cannot read it, 6 over `--max-bytes`, 7 its own watchdog fired
  (it exits after `--timeout` even if nobody waits), 8 PDFium not loadable, 2 bad
  arguments (`--version` says `protocol 6`: version 2 added the reader's long-lived
  `--serve` mode, §9.1, version 3 `--info`, §6.5, version 4 `--text`, below, version 5
  the `--serve` request `find`, version 6 the `--serve` request `outline`, §9.1). Core
  checks the render cap before
  starting it (`thumbs::render::MAX_RENDER_PDF_BYTES`, 4 GiB, `RenderConfig::max_bytes`;
  PDFium reads lazily and runs out of process with a time limit, so 4 GiB is only a
  sanity bound beyond real books and scans). There is no pre-scan of the file: a helper
  that overflows its stack only ends itself, which counts as a crash below. It runs at
  most 2 helpers at once (in an empty temp folder, no console window, in the providers'
  process tree: a Job Object / process group), kills the tree 2 s after the timeout,
  accepts at most 32 MB of PNG and decodes it within the usual limits; the 512 px page
  is written as `-512.jpg` and downscaled for `-256.jpg`. Declined (3–6) or an unusable
  image: no cover. A crash (any exit not listed, a signal) writes `<hash>.norender`
  (holding `THUMB_VERSION`): that file is not rendered again until the version changes.
  A timeout (exit 7, or ours) is not a crash: a slow disk or a busy machine is as likely
  as the file. Nothing is cached (the generate call fails with a timed-out I/O error, so
  the file is retried like an unreadable one), `<hash>.slow` is written, and the next
  try gets 4 × the limit; it is never made permanent. A helper that cannot start or a
  library that does not load (2, 8) turn rendering off for that file without marking
  it. A PDF without a cover that was looked at *without* a renderer gets `<hash>.none`
  holding `3 unrendered`: a `Thumbs` with a renderer treats it as not generated, so
  turning rendering on later retries it, while thumbnails that exist are never redone.
  The whole run sits inside the `<hash>.attempt` guard like any other reader.
- **Bounds.** The PDF helper takes PDFs up to 4 GiB (larger ones get no cover) and needs
  no budget (nothing is loaded in this process); archive entries over 64 MB are not
  read; archives whose central directory lists more than 100 000 entries or exceeds
  32 MB (by any end-of-directory record in the file's tail: the zip crate may fall back
  to an earlier one) are refused before the zip crate reads it; archive entries and
  images being decoded are taken from the one process-wide 256 MB byte budget
  (`extract::BUDGET`, shared with extraction and the reader); RAR / 7z: the same entry
  and count limits, encrypted entries refused, at most 256 MB of earlier entries
  decompressed in a solid archive, all inside the archive helper (§6.5); decoding is
  limited to 20 000 px a side and 256 MB of pixels. Batches render on at most 4
  threads. Reader panics become "no cover".
- **API.** `Library::thumbnail(hash, size) -> Result<Option<PathBuf>>` (lazy: cached
  path, or render now; `None` = no cover, or no present copy right now;
  `Error::HashNotFound` for an unknown blob), `Library::thumbnails_generate(hashes,
  sink, cancel) -> ThumbReport`, and for work off the library lock
  `Library::thumb_sources(hashes)` (one present, non-placeholder location per blob) plus
  `Library::thumbs()`, a `Thumbs` handle (`Send + Sync + Clone`) with `lookup`,
  `generate`, `get_or_generate`, `generate_all` and `clear`.
  `Catalog::cover_hashes(item_ids)` / `cover_hashes_all()` name the blob standing for
  each item (its preferred file, else a main one, else any present one; for a folder of
  images, its main image, §6.5). CLI:
  `archivist thumbs [dir] [--clear] [--pdfium <lib> --render-helper <exe>]` (or
  `ARCHIVIST_PDFIUM` / `ARCHIVIST_RENDER_HELPER`, which every other command uses too).
  The app finds the helper next to its executable (the sidecar) and PDFium among its
  bundle files (§10) and sets it on every library it opens; either missing means PDFs
  get no cover, details or text excerpt, never an error.
- **Online covers.** A book whose file has no readable cover (its `<hash>.none` marker:
  an EPUB without a cover image, a PDF the renderer could not draw or no renderer) can
  get one from Open Library, and only from there, only by ISBN (no title or author
  matching, which finds the wrong editions; a book without an ISBN keeps its generated
  cover), and only during a look-up run the user started or allowed to run after scans
  (§7.3), never otherwise in the background. It is part of the Open Library look-up the
  user already approved and sends nothing more than the ISBN; its consent text says
  covers are downloaded. The books answer carries the edition's first cover id
  (`details.covers`), cached with the answer (`TagResponse.cover`, not a signal);
  while the provider is still being asked about other files, threads of their own take
  the answered ones (`ProviderSink::cover` announces each cover, so the app shows it at
  once; an image several files share, like a season's poster, is downloaded once). A
  file whose own cover is not known yet is rendered
  first, and only a "no cover" result downloads `https://covers.openlibrary.org/b/id/<id>-L.jpg?default=false`
  (§7.2). The download is checked (at most 5 MB, `MAX_ONLINE_COVER_BYTES`; an `image/*`
  content type; JPEG, PNG, GIF or WebP by its magic bytes), decoded under the same pixel
  limits and byte budget as archive images and re-encoded to the usual two sizes as
  `<hash>-online-256.jpg` / `-512.jpg` (`Thumbs::store_online`); the raw download is
  never stored or served. Keyed by content hash like every cover, so moves, renames and
  duplicates share it, and disposable like the rest of the folder: after a clear, the
  next look-up run fetches it again from the cached cover id without asking the books
  API. A cached online cover is not downloaded again unless the run refreshes
  (`--refresh`). Which cover an item shows is the item's `CoverChoice`, kept in the
  catalog (`items.cover`, migration 7: `NULL` = auto, `file`, `online`): auto shows the
  file's own cover, else the online one (the file's own always wins by default, e.g.
  once a renderer draws a PDF that had none); `file` never shows the online one (the
  generated cover when the file has none, for a wrong edition); `online` prefers the
  online one. `Thumbs::cover(hash, size, choice)` picks it (lookups only),
  `Thumbs::status` / `Library::cover_status(uid)` say what exists and what is shown,
  `Library::set_cover_choice(uid, choice)` (or `Catalog::item_set_cover_choice`) sets
  it. The app's item rows carry the chosen cover; Details offers "Use online cover" /
  "Use the file's cover" whenever an online cover exists. CLI: `archivist cover [dir]
  <uid> [auto|file|online]` shows or sets it; `archivist providers run` fetches covers
  and reports them per provider.

### Additional folders

A library is one folder with the catalog (`.archivist/`), and may have more folders whose
files belong to it (`folders.rs`; CLI `archivist folder`, app: Settings › General).

- **Paths.** A file in one has a catalog path that starts with the folder's name and a
  colon: `Movies 2:/Heat (1995)/Heat.mkv`. No real folder can be called that on Windows or
  macOS; on Linux such a top-level folder is skipped with an error. `folders::split`,
  `inner` and `join` take paths apart, and `Roots` turns them into real ones, for every
  reader and writer of files.
- **Where it is** is kept per computer (`library-folders.json` in `home::local_dir()`, by
  library id). `library.toml` only holds the name and a hint: a library from someone else
  must not make Archivist read (or move files in) a folder nobody chose here, and drive
  letters differ. On another computer the user locates the folder once.
- **Adding** is refused for a folder that contains, lies in or is a folder of this library,
  or belongs to another one. Creating a library in such a folder is refused too.
- **Not there** (a drive that is off, or not located here): the scan leaves its files as
  they were and reports it (`ScanReport.unavailable_folders`), Organize skips its items
  ("its folder is not connected"), and nothing creates the folder.
- **Analysis** runs per folder, on the paths inside it: the folder's name is no evidence.
  A show's episodes in two folders are still one show, since that goes by name.
- **Filing** keeps every file in the folder it is in; the template applies inside it. The
  folder itself is never removed, even when it is empty.
- **Watched** like the library folder (below); one that comes back is noticed within seconds.
- **Taking it out** forgets its files, the items without a file elsewhere, its tag rules
  and its organize exceptions (`Catalog::forget_folder`). Nothing on disk changes.

### Noticing changes

While a library is open the app watches its folders (`watch.rs`, the `notify` crate) and
scans by itself; `[scan] watch = false` (Settings › General) turns it off. Opening a library
always scans.

- After three quiet seconds `scan::changes::Changes::settle` compares the reported paths with
  the catalog by size and modification time, as a scan does. What makes no difference is
  dropped: attributes, skipped files, and Archivist's own moves and downloads, so its work
  never sets off a scan.
- A file that differs must look the same twice, and must not be held by the program writing
  it (Windows), so half-copied files are not read. Finished ones wait at most two minutes
  for the others.
- Only then does `library://files-changed` go out. The UI starts the scan (`useAutoScan.ts`)
  when nothing is open or being typed, and leaves a gap between scans that grows with how
  long they take. Its progress shows only after a few seconds.
- Limits: network shares may not report every change, and Windows can refuse to eject a drive
  whose folder is being watched. A scan by hand, or turning it off, covers both.

## 4. Data model

Four concepts: **ontology nodes** (the tag tree), **items** (the things you collect),
**blobs** (file contents, identified by hash), and **locations** (where a blob currently
sits on disk).

**One content, one item.** `blobs.item_id` is a single reference, so identical content
belongs to exactly one item. When the same file ships with two products, it belongs to
one of them; the other copy is a *duplicate*: it stays where it is when its product is
filed, and the plan preview names it ("Duplicates left in place", with the path of the
copy that is filed). This is accepted for v1 (review D4). Zero-length files are the
degenerate case (they would all be one blob) and are skipped by the scan
(`ScanReport::skipped_empty`). Files beside videos are the exception (§6.7, "Files many
releases share").

**Roles.** Each blob has a role in its item: `main` (the file that stands for the item;
one of them is `preferred`), `alt-format` (the same work in another file type),
`supplement` and `extra` (maps, handouts and other files of a product), and `page`: an
image of an item that is a folder of images (§6.5, "Folders of images"), other than its
main image. An item with `page` files is a *folder item*: Details says "N images" and
keeps the images folded away, the reader reads its images as one book (§9.1), Organize
moves them as one folder (§8.1) and `ItemSummary::images` / `archivist ls` give its
image count (`ItemDetail::is_image_folder`).

### 4.1 Content addressing

Every file is identified by the **BLAKE3 hash of its contents**, which is the primary key
of the `blobs` table. Paths are only a mutable property of a blob.

Consequences (all intended):

- **Renames and moves are free.** A file that moved outside the app is still the same blob;
  the rescan just updates its location. No device/inode heuristics needed for identity.
- **Duplicates are structural.** Two paths with the same hash are two locations of one
  blob; the "Duplicates" view is a `GROUP BY hash HAVING count > 1`.
- **Everything derived from content is cached by hash:** extracted metadata, text
  excerpts, thumbnails (`thumbs/<xx>/<hash>-<px>.jpg`), and provider results (§7). Re-analysis of an
  unchanged file costs nothing, even after it moved or the catalog was rebuilt.
- **The journal references hashes,** so filing can verify content regardless of path.
- **Filing verification is exact:** before each move the source must match the catalog
  stat, else a rehash must equal the expected hash; cross-volume copies are
  BLAKE3-verified before the source is deleted (§8.1).
- **A vanished file is remembered until the user says otherwise.** Its locations become
  `missing` and its item stays (in the Missing list), so a file that comes back (a drive
  plugged in again, a sync finishing) rejoins it. "Remove from library"
  (`Library::forget_missing`, module `forget`) forgets a blob whose every location is
  missing, with those location rows and its signals, and deletes an item left with no
  blob and no placeholder (reading progress, tags and suggestion go with it; another
  file of a kept item becomes the preferred one). Files left out by the scan rules,
  online-only placeholders that still exist and files present elsewhere are never
  touched. Refused while an interrupted Organize waits.

Costs and mitigations:

- **Hashing is I/O-bound.** BLAKE3 runs at several GB/s per core (files are streamed,
  never memory-mapped; files run in parallel and large ones use `rayon` inside BLAKE3),
  so disk speed is the limit. A **stat cache** on `locations`
  (`size`, `mtime`, `file_key`) means a file is only rehashed when its stat changes.
  First scan of a large library shows progress and is resumable; items appear as they hash.
- **Content changes create a new blob.** If a file at a known path changes (e.g. another
  app rewrote PDF metadata), the scan sees a new hash at the old path and records a
  **supersedes** link from the new blob to the old, carrying over the item assignment.
  The user sees it as "file updated", not "new file".
- **Cloud placeholders** (iCloud/OneDrive files-on-demand) cannot be hashed without
  downloading. They are recorded as `pending` locations and hashed when available.
  One that was never read still gets an item (a *placeholder item*, below), so the
  library looks complete.

Hash encoding: 32 raw bytes in SQLite (`BLOB`, `WITHOUT ROWID` tables); shown in the UI,
CLI, journals and provider requests as `b3:` + lowercase hex (shortenable to a unique prefix,
like git).

Implementation notes (M1), deviations from the sketch below:

- `locations.mtime` is nanoseconds since the Unix epoch. `file_key` is `dev:inode` on
  Unix and `volume serial:file index` on Windows (`GetFileInformationByHandle`, opened
  without data access; placeholders get none).
- There are extra indexes (`items(title COLLATE NOCASE, id)` for keyset pagination, and
  `locations(state)`, `blobs(supersedes)`, plus one per remaining foreign key) and a
  `meta(key, value)` table. The schema below plus the later additions (§6.5, §8.1, §7.3)
  is catalog version 1 (`PRAGMA user_version = 1`); a future change appends a
  migration, and a catalog with a newer version than the build knows is refused
  (`Error::UnsupportedCatalog`). Version 2 adds `suggestions.missing` (§6.5); version
  3 adds `locations.item_id` (partial index `locations_item`) and the
  `placeholder_signals` table for placeholder items (below). Pending locations left
  without an item by an older version get their placeholder item on the next scan.
  Version 4 adds tag provenance (`item_tags.source`, `state`, `added`, index
  `item_tags_source`) and tag groups (`node_types.facet`, `position`), §4.2.
- Ignore globs that contain `/` match the whole relative path. Globs without `/` match
  any file or folder name, as in `.gitignore`. Matching is case-insensitive.
- A placeholder is always recorded as `pending` (checked before the stat cache, since a
  dehydrated file keeps its stat); if its stat still matches the cached hash, the hash
  is kept, because its identity is already known. (Changed in M3: pending files are
  never moved by filing.)
- **Placeholder items** (catalog v3). A placeholder whose content was never read has
  no hash, so no blob; it gets an item anyway, linked through `locations.item_id` (set
  only while `hash` is NULL; the blob link replaces it once content is known). The
  item is titled from the file name like any other (`title_from_path`). Nothing is
  read from it: no hashing, content extraction, covers or look-ups; analysis builds
  its evidence from its path and file name only (`extract::path_signals`, computed,
  never stored, since `signals` is keyed by hash), so it gets a suggestion and can be
  reviewed and placed by name. User decisions that are normally `user` signals on the
  content (the chosen place, a rejected path) are kept in `placeholder_signals`
  (item id, key, value) until the content arrives. `ItemSummary::online_only` is true
  when nothing of the item is on this computer: a placeholder item, or an item whose
  known files were all made online-only again; `ItemDetail::placeholders` lists the
  never-read files. Placeholder items count in "All items", have `added` from the
  file's mtime, are found by search (their paths are in the FTS row), and are never
  duplicates (no hash).
  - *Download.* When a later scan finds the file present and hashes it, a new blob
    joins the same item: uid, place, status, fields, reading status and tags stay;
    `placeholder_signals` move to `signals` on the new hash; extraction, covers and
    look-ups then run as usual (`ScanReport::hydrated`). If the content is already
    known (an exact duplicate of an existing blob), the existing item is kept and the
    placeholder item is merged into it (`review::join_items`, its uid redirected via
    `item_redirects`); when the existing item is undecided and the placeholder item was
    placed by the user, the placement (leaf, fields, title, status, `assigned_by`)
    carries over, as do a reading status and tags. A whole item is merged only when it
    consists of that placeholder alone (review C22): when the placeholder stood for an
    item with other content (a known file that went online-only and came back holding
    something else), only that location changes owner; the item and its blobs stay, and
    if its content still lives at another present path the downloaded file is treated
    as new content, never as that item's.
  - *Known file made online-only again:* keeps its blob and item (stat matches). If its
    stat changed while online-only, the location loses its hash and becomes a
    placeholder of the same item (no second item); the downloaded content joins it.
  - *Moved while online-only:* a new placeholder path whose size and mtime match exactly
    one vanished never-read placeholder (and no other new placeholder) takes over its
    item (`renamed`).
  - *Gone:* a vanished placeholder is marked `missing` like any file (the item shows as
    missing); one the `[scan]` rules now exclude is marked excluded like any file (its
    item is kept, see below).
  - `ScanReport::online_only` counts never-read placeholders seen by the scan (also
    counted in `pending`), `online_only_paths` lists the first 50.
  - Tests simulate online-only files with iCloud stubs (`.Name.pdf.icloud`), which the
    walker recognizes by name on every platform, so they use the real detection path
    (`tests/placeholders.rs`).
- Locations keep the NFC `path` as their key and, in `disk_path`, the on-disk spelling
  when it differs (NTFS does not equate NFC and NFD names). Every file access (extract,
  filing) uses the disk spelling; two NFC-equal names in one folder are reported.
- A scan whose root cannot be read fails instead of marking everything missing; when
  more than half of the known files (and at least 20) vanish at once, none is marked
  missing and the report sets `suspicious_vanish` (`Library::scan_confirm_missing`
  marks them after the user confirms). Both sides of that ratio count the same
  population: paths that were live (present or online-only) and are still in scope
  (review C30). File keys are compared by inode only (device
  numbers change on remount). Files are hashed by streaming (no mmap) and discarded
  if their size or mtime changed while reading. A changed file whose old content is
  still present elsewhere (copy, then edit) becomes a new item instead of superseding.
  Content changes at known paths are recorded after every other file of the scan
  (review C23), so a copy found in the same scan counts whatever the file names;
  a superseding blob takes over the `preferred` flag. Hard links (same file key) are
  not duplicates.
- A cancelled scan keeps the batches it already committed and skips marking files as
  missing. Cancel takes effect within about a second in every phase: the walk checks it
  per entry; recording stat hits and placeholders checks it every 256 files (each file is
  recorded on its own, so what is done is kept); hashing checks it per file and, inside a
  file, before each 4 MiB read (a multi-gigabyte file or a slow cloud or network folder
  stops between chunks; a file stopped mid-way is not recorded, so the next scan hashes
  it). Each batch of 256 is one transaction: files hashed before the cancel are committed
  with it, never half a batch. The analysis after the scan stops the same way: path
  signals every 256 blobs, content extraction per file, a running PDF helper is killed
  and a call waiting for a helper slot gives up (the file is not an error and nothing is
  cached, so the next analysis reads it), and grouping, resolving and writing every 256
  items roll back their one transaction.
- Since the review fixes: a new path with the size and mtime of a vanished location
  (and the same file key where both have one; without keys only when the match is
  unique) is a rename and is not read again. Known paths that the current `[scan]`
  rules no longer include (narrowed extensions, a new ignore glob, a new nested library)
  are *excluded*, not missing (review C29): their locations get the state `excluded`
  (`ScanReport::excluded`), they do not count towards a mass vanish, and their items
  keep every decision (place, fields, tags, reading state; online-only placeholder
  items included). An item whose paths are all excluded is hidden from lists and
  counts (`items_query`, `items_count`, `stats`; it still opens by uid) and loses its
  pending suggestion; when the rule is removed the files are found again at their
  rows and the item comes back unchanged. Excluded rows are never taken for the old
  path of a rename. Zero-length files are skipped. On macOS, dataless
  files (`SF_DATALESS` in `st_flags`: iCloud Drive "optimize storage", Dropbox and
  OneDrive via File Provider) are placeholders like OneDrive's Windows placeholders.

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
  parent_id INTEGER REFERENCES nodes,     -- v11: always NULL, values are flat (§4.3)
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
  uid       TEXT NOT NULL UNIQUE,          -- stable id (UI state, journals)
  title     TEXT NOT NULL,
  leaf_node INTEGER REFERENCES nodes,      -- v11: always NULL; the place is in item_tags (§4.3)
  fields    TEXT NOT NULL DEFAULT '{}',    -- JSON: volume, year, issue, isbn, category…
  reading   TEXT NOT NULL DEFAULT 'unmarked',
  status    TEXT NOT NULL DEFAULT 'inbox'  -- 'inbox' | 'proposed' | 'kept' | 'accepted' | 'filed'
);
CREATE TABLE item_tags (                    -- tags (§4.2) and place values (§4.3)
  item_id INTEGER NOT NULL REFERENCES items ON DELETE CASCADE,
  node_id INTEGER NOT NULL REFERENCES nodes,
  source  TEXT NOT NULL DEFAULT 'user',     -- v4: comicinfo|opf|pdfinfo|filename|provider:<id>|user
  state   TEXT NOT NULL DEFAULT 'applied',  -- v4: applied | removed (by the user: a tombstone)
  added   INTEGER NOT NULL DEFAULT 0,       -- v4: unix seconds (primary value of a group)
  PRIMARY KEY(item_id, node_id)
);
CREATE INDEX item_tags_node ON item_tags(node_id);
CREATE INDEX item_tags_source ON item_tags(source, state);
-- v4: node_types gains facet (1 = a tag group) and position (display order).
-- v11: a suggestion's place values (§4.3).
CREATE TABLE suggestion_nodes (
  item_id INTEGER NOT NULL REFERENCES suggestions ON DELETE CASCADE,
  node_id INTEGER NOT NULL REFERENCES nodes,
  PRIMARY KEY(item_id, node_id)
) WITHOUT ROWID;

-- Content (primary identity) --------------------------------------------
CREATE TABLE blobs (
  hash       BLOB PRIMARY KEY,             -- BLAKE3, 32 bytes
  size       INTEGER NOT NULL,
  media_type TEXT NOT NULL,                -- sniffed from content, not the extension
  item_id    INTEGER REFERENCES items ON DELETE SET NULL,
  role       TEXT NOT NULL DEFAULT 'main', -- 'main' | 'alt-format' | 'supplement' | 'extra' | 'page'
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

Rules: index every foreign key, never correlate a subquery per row, paginate every list
(keyset pagination), use FTS5 with Unicode folding for search.

#### Large videos: a quick fingerprint

Reading a whole film just to identify it would make the first scan of a movie library take
hours. A video (recognized by its content, not its name) of 64 MiB or more is therefore
identified by a **fingerprint**: BLAKE3 over a tag that sets it apart from every ordinary
content hash, its size, 16 samples of 1 MiB spread evenly over it and its last MiB
(`scan/hasher.rs`). Everything keyed by hash works as before: renames, duplicates,
covers, look-up answers.

- **What it can miss:** a change of the same size that falls between two samples goes
  unnoticed. Players and taggers rewrite the start or end of a file, which are sampled.
- **Filing does not rely on it.** A move to another drive hashes every byte it reads and
  every byte of the copy before the original is deleted (§8.1).
- Videos catalogued before this keep the hash they have until they change on disk.

### 4.2 Tags (facets)

**Item types** (`[types]` in `library.toml`, `tags::TYPE`): what kind of thing an item is
(Adventure, Map, Monster, Character option). A closed list per library: the preset's
(`types = [...]` with known spellings as `seed.type`, e.g. Subclass = Character option),
plus the user's own (Settings › Types). Types are tags of the Type group, so they filter,
browse and search like tags, but only the library's types are applied (its spellings and
plurals: "maps" finds Maps) and an item has at most one: the user's own choice wins, else
the strongest source's. Names give the obvious ones (`extract::type_hint`, path signal
`type`): a `Maps/` folder or a file named as a map is a Map, tokens a Token, handouts a
Handout, `.mp3` Audio, `.stl` a 3D model; the assistant (§7.5) and the user set the rest.
`[types] hidden` types (Map, Token) are left out of the lists (`ItemFilter.hide_types`)
unless the user shows them or filters by that type. TTRPG types tell the game's own rules
(**Core rules**: core rulebooks, quickstarts, starter sets) from books that add to them
(**Supplement**: expansions, sourcebooks, setting books); names give those too. A library
from before types had a "Product type" group: when it is opened, its tags become types
(those that are one of the library's types, unless the item has a type) and the group
is deleted (`tags::fold_product_type`).

TTRPG types also include **Setting** (a world to play in, tied to a system or not),
**Magazine** (Knock!, zines) and **GM advice** (running and designing games, any system).

**Tagging many items** (`crate::bulk`): libraries are laid out in many ways, so Archivist
never guesses what a folder means (no game system from a "D&D" folder). The TTRPG
groups **Game system** and **Edition** are filled by the user, the assistant or a
look-up, and the user can tag many items at once:

- a **selection** (the selection bar's Add tag… and Remove tag…), as the user's own tags;
- **everything in a folder**: the sidebar's **Folders** are the library's own folders on
  disk (`Catalog::folders`, from file paths, organized or not); a folder lists everything
  under it (`ItemFilter.folder`) and its menu tags it all;
- **Tag by subfolder**: each folder directly inside one gets a tag named after it, after
  a review: one row per subfolder with the proposed value (an existing value or preset
  spelling it matches, "Dungeons and Dragons" → D&D; an edition is named with the system
  of the folder above, "D&D 5e"; otherwise the name, marked new and unticked when others
  are known), its item count, editable and skippable.

Folder tagging can **keep tagging**: a folder rule (`tag_rules`, Settings › Tags) gives
everything under the folder the tag, files added later too. Tag sync applies rules with
the source `folder`, above files and look-ups (a rule's type beats a type from names);
the user's own tags and removals still win. Removing a rule removes its tags, or keeps
them as the user's own.

Words, as the owner settled them: a **field** is one value per item, a fact (release
year, series start year, issue, volume, page count, ISBN, title, subtitle; `items.fields`
and the suggestion's fields). A **tag** is a label, many per item, shared across items
and browsable (Horror, Grant Morrison, Vertigo). A **facet** is the kind of tag (Genre,
Writer); the word is internal only: the app says "details" (fields) and "tags", and
shows a facet's label as a heading. Folder levels are facets whose tags also decide
folders; every other facet only describes and filters, and never moves a file unless
the user makes it a folder level. Code: `crates/archivist-core/src/tags.rs`.

- **Facets** are node types with `node_types.facet = 1`; a facet is *active* while it is
  not a node level (`hierarchical = 0`). Presets list theirs (`[[facets]]`, §5); they are
  added to a catalog once, when it is opened (`meta.facets_seeded`), so a group the user
  removed does not come back. Comics' `publisher` and books' `author` are facets that
  stay inactive while they are folder levels of places (their value is the place) and
  become tag groups if the user removes them as levels. The user adds groups by label
  (`facet_add("Story arc")` → id `story_arc`, made unique), renames and removes them
  (removing deletes the group's tags and tombstones and its values; a group used as a
  folder level must be taken out of the folder structure first; nodes a place still
  uses stay and the type only stops being a facet).
- **Values** are top-level nodes of the facet's type, confirmed. Matching reuses the
  ontology: normalized names and aliases (`normalize_name`), then the preset's
  `seed.<facet>` spellings (`Sci-Fi`, `SF` → Science Fiction; `HC` → Hardcover; Series
  → Issue; the seed's aliases are added to the node); a value written all in lower
  case is title-cased; `Unknown`, `N/A`, `Rating Pending` are dropped; language codes
  become names (`en-GB` → English). Merging two values (`node_merge`) moves the tags and
  makes the old name an alias, so the file's spelling keeps finding the survivor;
  renaming keeps the old name as an alias too.
- **Applying** (`tags::sync`, after every analysis and after look-ups): signals become
  tags. Mapping (signal key → first *active* facet): `genre` → Genre; `writer` → Writer,
  else Author, else Designer; `author`, `co_author` → Author, Writer, Designer;
  `artist`, `illustrator` → Artist; `characters`, `team` → Characters; `story_arc`,
  `imprint`, `format`, `age_rating`, `language`, `universe`, `publisher`, `designer`,
  `level_range`, `product_type`, `edition_era` → the facet of that name; EPUB `subject`
  → Genre when it names a known genre (seed or existing value; BISAC paths like
  `FICTION / Fantasy / Epic` → Fantasy), else Subjects (books) or Genre; PDF `keywords`
  (split on `,` `;`) → known genres, else Subjects, else nothing (keywords are noisy);
  a look-up's `concept` → Genre only when it is a known genre; any other key equal to
  an active facet id feeds that facet (custom groups, scripts, AI models). `user` and
  `path` signals are never tags (they are placement); look-up tags below 0.5 are left
  out. One row per item and value; its `source` is the strongest source naming it
  (user, then ComicInfo/OPF, PDF info, the file name, look-ups).
- **User edits win.** `source = 'user'` rows are never touched by `sync`; removing a tag
  (`item_tag_remove`) leaves `state = 'removed'`, a tombstone that keeps every later
  analysis, re-extraction or look-up from adding it again; adding it by hand applies it
  again as the user's. `tags_remove_source("provider:comicvine")` ("Remove all tags from
  ComicVine", per library) tombstones every applied tag from that source, so asking
  ComicVine again (or its cached answer) does not bring them back either. Tags whose
  source no longer says them (a changed file) are dropped unless the user owns them.
  Joining items moves their tags (tombstones too).
- **Decade** is derived, not stored: the release year (`year` of the item's fields, else
  of its suggestion) floored to ten (`1990s`), computed in the item queries. It is
  browsable and filterable (`d:1990`), listed by `facets()` as `derived`, and usable in
  templates as `{decade}`.
- **Queries.** `ItemFilter { tags: [node ids], decades: [1990] }`: values of one facet
  are alternatives (OR), facets must all match (AND), set-wise (`GROUP BY item HAVING
  count(DISTINCT type) = …`). `Catalog::facet_counts(filter, only, limit)` lists each
  active facet with values (most items first, at most `limit`, selected values always
  kept, `total` = distinct values) for the items `filter` selects, a facet's own
  selection left out for its counts (so its other values say what OR-ing them would
  add); one query for all unselected facets plus one per facet with a selection, then
  Decade. `facets(tag_levels)` (values and items per group), `tag_values(facet, search,
  limit)` (word-prefix match over names and aliases, most used first),
  `tag_source_counts()`, `item_tags(uid)`; `ItemDetail.tags` holds the applied tags.
  Search: the FTS `tags_text` holds the names and aliases of the applied tags, refreshed
  whenever an item's tags change (sync, edits, removal by source, merge, rename).
- **Primary value** of a facet for an item (used by tag levels, §8.1): of its applied
  tags in that facet, the one from the strongest source (user, ComicInfo/OPF, PDF info,
  file name, look-ups), then the earliest added (`added`, then insertion order). So the
  first universe the user gave wins; to change it, remove the others or remove and add
  again.
- **Measured** (release, the synthetic 20k-item library of `tests/analyze.rs`): applying
  6,667 tags 0.55 s, a pass that changes nothing 0.09 s.
- **API and CLI.** `Library::{tags_refresh, item_tag_add, facets, facet_remove}`,
  `Catalog::{item_tags, item_tag_remove, tags_remove_source, tag_values,
  tag_source_counts, facet_counts, facet_add, facet_rename, tags_sync}`. CLI:
  `archivist tags [dir]` (groups with use), `show <uid>`, `add <uid> <group> <name>`,
  `remove <uid> <group> <name>`, `remove-source <source>`, `group-add <label>`,
  `group-remove <id>`, `refresh`. Tests: `tests/tags.rs` (extraction per source to
  tags, normalization and aliases, user edits across re-analysis, filters, counts and
  search, groups, a tag group as a folder level), `tests/providers.rs` (Metron and
  ComicVine tags from mocked answers, removal by source surviving a cached re-ask, the
  ComicVine detail switch), unit tests for each extractor, the mapping and the v3 → v4
  migration, the app's IPC test `tags_are_shown_browsed_edited_and_used_as_folders`.

### 4.3 Folder levels are fields

An item's place is not a position in a tree of folders: it is the item's values for the
library's folder levels (publisher and series; system, edition and category), and the
folders are derived from them. With complete fields, any folder structure can be rebuilt
by changing the template (§5).

- **Values, not a tree.** Every node is a flat value of its type (`nodes.parent_id` is
  always NULL); names are unique per type, with aliases. One "Annual" series serves
  every publisher that has one. Shared names (publisher, series, system…) are
  references to these values, so a rename or merge reaches every item at once;
  item-only values (title, volume, year, isbn) stay plain `items.fields`.
- **Where a place is stored.** An item's place values are rows of `item_tags` for
  types with `node_types.hierarchical = 1`, at most one per level (source `user`, or
  `provider:assistant` for the assistant's answers). A suggestion's place is
  `suggestion_nodes`. Level order comes from the `parent_type` chain of the schema.
  Tag sync never touches level values: active tag groups are `facet = 1 AND
  hierarchical = 0`. A level removed from the schema keeps its values as a tag group.
- **The tree in the sidebar** is derived: a trie of the places items (and pending
  suggestions) share, so a value used under two parents shows under both. The app keys
  tree rows by their path of values (`OntologyNode.path`), and a view, a filter
  (`ItemQuery.place`) or a correction (`proposal_accept`'s `place`) names a place by
  that path: items with every one of its values.
- **Analysis** builds its in-memory tree (§6.2) from the same shared places; a value
  analysis proposes reuses an existing value of that name. Rejecting a value rejects
  the name for its type everywhere (`node_rejections` with parent 0).
- **Everything outside the catalog sees plain fields.** The assistant (§7.5) reads and
  sets `publisher`, `series`, `system`… like any other field: a level field sets the
  value at once, and when every required level is set the item is accepted
  (`assigned_by = 'assistant'`) and its suggestion dropped. A place the user chose is
  never changed; "Forget the assistant's answers" restores the place from
  `assistant_before.place`.
- **Migration (v11).** Each item's and suggestion's ancestor chain is copied into
  `item_tags` / `suggestion_nodes`; then nodes are flattened deepest first: a node whose
  type already has a top-level value of the same name is merged into it (items,
  suggestions, aliases, folder rules, rejections and confirmation move over), any
  other just loses its parent.
- **Removed:** moving a node under another parent (`node_move`, `archivist node move`)
  — there is no parent to move under.

## 5. Schemas and presets

A **preset** is a TOML file defining levels, item name, template, fallback, scan
extensions and a seed ontology (known publishers, game systems with editions). Presets
ship in `presets/`. On creation the schema (levels, item, template, fallback) and the
extensions are copied into `library.toml`, so those never depend on the app version.
The seed is not copied: it is read from the built-in preset named by `type` at analysis
time (§6.5). A preset's `[providers]` section is copied too: the comics preset lists the
built-in Metron and ComicVine look-ups (`enabled = ["metron", "comicvine"]` with their
tables), so a new comics library shows them in Settings › Look-ups as "not allowed on
this computer" and "needs login / key". Listing is never permission (§7.3): they send
nothing until this computer approves them and their login or key is saved. Analysis heuristics are also keyed on the level names `publisher`,
`author`, `series`, `edition` and `category`, so a custom schema with other level names
gets no seed and none of those heuristics, only generic folder and filename matching.

| Preset  | Levels (folders)                        | Item     | Template |
|---------|-----------------------------------------|----------|----------|
| Comics  | publisher › series                      | volume   | `{publisher}/{series}/{series} v{volume:02}{ #issue:03?}{ - subtitle?}.{ext}` |
| TTRPG   | system › edition? › category › product  | file set | `{system}/{edition?}/{category}/{product}/{file}` |
| Books   | author › series?                        | book     | `{author}/{series?}/{series_index?} - {title}.{ext}` |
| Movies  | movie (title and year)                  | movie    | `{movie}/{movie}{ - cut?}{ - quality?}{ - part?}.{ext}` |
| TV      | show › season                           | episode  | `{show}/{season}/{show} - {code}{ - episode_title?}{ - quality?}.{ext}` |
| Custom  | user-defined                            | user     | user-defined |

Tag groups per preset (`[[facets]]`, §4.2; Decade is added to every library, derived):

| Preset | Tag groups (labels) |
|--------|---------------------|
| Comics | Genre, Universe, Imprint, Writer, Artist, Story arc, Characters, Format (TPB, Hardcover, Issue, Omnibus…), Age rating, Language; Publisher (only when it is not a folder level) |
| TTRPG  | Genre / Setting, Product type, Designer, Level range, Edition era |
| Movies | Genre, Director, Cast, Collection, Studio, Quality, Age rating, Language |
| TV     | Genre, Cast, Network, Quality, Age rating, Language |
| Books  | Genre, Author (only when it is not a folder level), Language, Subjects |
| Custom | Genre |

Seed spellings for tag values: genres per preset, comics formats and imprints, TTRPG
product types and edition eras (`[[seed.genre]]` …), read from the built-in preset like
the other seeds.

TTRPG note: the **product** is the item; its files (main PDF, maps, handouts, VTT assets)
are the item's files with roles, placed under the product folder keeping their names.

### Templates

- `{field}`, `{field:02}` (zero-pad), `{field?}` (optional; drops the segment and its
  adjacent separator when empty), `{ - field?}` (punctuation and spaces before the name
  are written only when the field has a value: `Locke & Key v02 - Head Games`, or just
  `Saga v01`), `{ext}`, `{file}` (original filename), `{original_path}`.
- The comics template keeps a volume's subtitle (`subtitle`: the ComicInfo title, the
  file name's part after the volume — `Locke & Key - Vol 02 - Head Games` — or what
  follows the volume in an EPUB/PDF title) and the issue number of single issues
  (`The Invisibles v01 #003.cbr`), so issues of one volume never collide. Existing
  libraries keep the template in their `library.toml`.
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

**Items are always identified; moving files is optional.** Analysis suggests a place, a
title and details for every item, whatever `[filing] mode` says. With `catalog-only` (what
the app creates; "Leave them where they are" in Library Settings › General) places exist
only in the app, and nothing about moving files is shown; with `move` Organize is there too.
Before 0.4 organizing could be turned off (`[organize] enabled = false`): such a library is
read as `catalog-only` (`read_config`), and the key goes with the next save.

**Sure matches are made by themselves** (`[organize] automatic`, on by default, no setting in
the app). A suggestion is accepted without asking (`items.assigned_by = 'auto'`) when it is
complete, at or above `HIGH_CONFIDENCE`, and a source that *knows* names every level at 0.8
or more: the file's own details (ComicInfo, OPF, `.nfo`), TMDB, Metron, ComicVine, Open
Library or the user (`resolve::KNOWING`). A show's season may come from the name. Folder and
file names, PDF details and AI models never make a match by themselves, however clearly they
read; nor does a service that chose between several shows of one name (0.6) or was given the
title by a model (0.7). The app lists these items under "Matched automatically"; "That's
wrong" in Details takes one back (`items_unplace`) and remembers it like a rejection. Everything
else waits under Needs review, where the list groups a show's episodes (or a series' issues)
to accept in one go. Reviewing is never pressed on a library whose files stay in place: no
bar, no jump after a scan.

**Folders with their own scheme** (`[[organize.folder]]`, `FolderScheme`): a folder (and
everything below it; the deepest such folder decides, folder names compared whole and
without case) can be organized another way than the library's schema. The one scheme so
far is `keep`: the folder is left as it is, for things that have no place in the schema
(a TTRPG library's top-level `Maps/` or `Tokens/`, which have no system). Its undecided
items are still grouped, tagged, typed, covered and indexed, but analysis gives them no
suggestion and the status `kept` instead of `inbox`/`proposed`, so they are neither in
review nor Unsorted, and Organize (which moves accepted items only) never moves them. An
assistant's folder levels are ignored for them (its type, tags and fields are kept), and
`library_info` lists the folders. The user can still place one by hand: that is a
decision like any other. Removing the folder makes its items undecided again on the next
analysis. Set in Settings › Folder structure ("Folders left as they are") or from a
folder's right-click menu ("Leave this folder as it is").

### 6.1 Signal extraction (offline, always on)

| Source        | Gives |
|---------------|-------|
| Folder path   | existing hierarchy (each folder level mapped to schema levels by depth or by match) |
| Filename      | volume/issue (`v03`, `#12`, `Vol. 3`), year `(2019)`, edition markers (`5e`, `2nd Ed`), scan-group noise to strip; tags: a format in brackets (`[TPB]`, `(HC)`, `(Digital)`, `(Digital-Empire)`, `(Omnibus)` → `format`), a TTRPG level range (`Levels 1-5`, `lvl 3`, `(1st-3rd level)` → `level_range`) |
| ComicInfo.xml (CBZ/CBR/CB7) | series, volume, number, publisher, year, title; tags (one signal per value, lists split on `,` and `;`): Genre, Writer, Penciller/Inker/Colorist → `artist`, Characters, Teams → `team`, StoryArc → `story_arc`, Imprint, Format, AgeRating → `age_rating`, LanguageISO → `language`. A `<Volume>` that is a year (1900–2100) is also the series start year (`series_year` field) |
| EPUB OPF      | title, author (the first creator with role `aut` or none), series (calibre:series / belongs-to-collection), ISBN, publisher, year; tags: other authors (`co_author`), illustrators (`ill`, `art`: `illustrator`; roles from `opf:role` or EPUB 3 `refines`), each `dc:subject` (`subject`), `dc:language` |
| PDF info      | title, author, subject, keywords (tags, see §4.2), page count, producer |
| Content hash  | identity, duplicates, cache key for all derived data (§4.1) |

Each signal is stored with a confidence. Embedded metadata > curated folder path >
filename parsing.

### 6.2 Resolution and ontology proposal

1. Normalize values (casefold, NFKC, strip punctuation/articles) and match against
   existing nodes + aliases.
2. Unmatched values cluster into **proposed nodes** (fuzzy match: token-set similarity
   + edit distance, threshold per node type). "Dungeons and Dragons 5e" and "D&D 5E"
   should land in one cluster → one system node + one edition node.
3. Level order is enforced: an edition proposal goes with a system. Values are flat
   (§4.3); the tree analysis works on is the places items already share.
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
- Every user correction becomes a strong `user` signal for that item. It applies to that
  item only: teaching an extracted value as an alias ("Always file 'Marvel
  Masterworks' under X-Men") is an explicit opt-in at correction time, unchecked by
  default (review C6).
- Tags from providers land in the **same review queue** as rule-based ones, labelled with
  their source.

### 6.5 Implementation notes (M2)

**Parts of products** (TTRPG; catalog v8 `items.part_of`). A product's maps, tokens and
handouts (under `Maps/`, `Tokens/`, `Handouts/` in its folder, or named as one next to it:
`Tomb of Annihilation - Maps.zip`; `group::is_part`) are not joined into it: each
document is an item, the pictures of each folder one item (a lone picture one too), with
`part_of` the product's item, so they are found, tagged and hidden on their own. A part an
earlier analysis joined into its undecided product is taken out again into a new item
(`apply_part`; a decided product keeps its files). A generic folder name is told apart
by its parent's (`Curse of Strahd Maps`). Details shows "Part of" and a product's parts.

What `archivist analyze` / `Library::analyze` actually does (modules `extract`,
`ontology`, `analyze`, `review` in `archivist-core`):

- **Analysis tables.** `suggestions(item_id PK, fields JSON, confidence, reasons JSON,
  created)`: one pending suggestion per item; its place values are `suggestion_nodes`
  (§4.3, v11; so merging/rejecting values re-points or drops suggestions with plain
  SQL). `extract_state(hash, content_ver, path_key)` records which
  extractors ran. `node_rejections(type_id, parent_id, alias)` remembers rejected names.
  `items.grouping` (`auto` | `user`) and `items.assigned_by` (`accept` | `user`). New item
  status `accepted` (placed in the hierarchy, not yet filed; M3 sets `filed`).
- **Extraction.** Content signals (`comicinfo`, `opf`, `pdfinfo`) are extracted once per
  hash and `CONTENT_VERSION`, in parallel, best-effort (errors and panics → no signals +
  a `tracing::debug!` line, listed in the report). PDFs are read by the PDF helper
  (`archivist-render --info`, below) when the library has a renderer
  (`Library::set_renderer`; the app sets it on every open, the CLI from
  `ARCHIVIST_PDFIUM` / `ARCHIVIST_RENDER_HELPER`): title, author, subject, keywords,
  creator, producer and the page count, for PDFs up to the render cap (4 GiB); encrypted
  files yield nothing. Without a renderer PDFs are left pending (nothing recorded, no
  error) until there is one; a helper that ran out of time or could not start is retried
  next time, one that crashed records the file as having no details. Comic archives are
  read by the container they
really are, sniffed from the magic bytes whatever the extension (`PK\x03\x04` ZIP,
`Rar!\x1a\x07\x00` RAR 4, `Rar!\x1a\x07\x01\x00` RAR 5, `7z\xbc\xaf\x27\x1c` 7z;
unknown bytes are tried as a ZIP), and the scan records that container: a `.cbr` that is
a ZIP becomes `application/vnd.comicbook+zip`, a RAR `application/vnd.comicbook-rar`, a
7z `application/x-cb7` (module `extract::archive`). ZIPs keep the directory limits
below and are read in-process (entries stored with `\` are found by the `/` name they
are listed under); RAR goes through `unrar` (list, then extract the one entry into
memory), 7z through `sevenz-rust2` (the 32-byte start header is checked first: the
header it names must lie inside the file and be ≤ 32 MB), both only in the archive
helper process (below). Both: at most 100 000 entries, `ComicInfo.xml`
≤ 4 MB, encrypted entries and archives with encrypted headers refused, entries split
across volumes refused, and in solid archives at most 256 MB of earlier entries are
decompressed (and dropped) to reach one, else the entry is refused. `CONTENT_VERSION` is
4 (2 re-extracted files read before CBR/CB7 support; 3 reads the tag fields of §6.1; 4
reads PDFs through PDFium, PDFs over 200 MB included, so an existing library re-reads
its files' metadata once on the next analysis). Path
signals (`dir`)
  and filename signals (`cleaned`, `series`, `volume`, `issue`, `year`, `edition`,
  `edition_prefix`, `category`, `product_code`, `tag`, `format`, `level_range`) are
  recomputed when the blob's first present path (or `PATH_VERSION`, now 4) changes.
  **Details belong to the content the scan hashed** (second review, C21): before a
  file is read and again after, its size and modification time must equal the scan's
  location row. Otherwise the result is discarded, `content_ver` is not written (the
  hash stays unextracted, so the next analysis after a scan reads it) and the file is
  reported as "changed since the last scan: scan again" (`ExtractReport::changed`,
  also in `errors`). The check wraps the PDF helper's `--info` read the same way, and
  a file evicted to the cloud since the scan is skipped and retried before any helper
  opens it (`cloud::ensure_local`, C13). Thumbnails, look-up text and the planned
  text index need the same contract (owned elsewhere).
- **Acceptance rule: derived results belong to verified content** (review D6.3). A
  worker that stores anything derived from a file (details, signals, text, covers,
  look-up input, index entries) checks that the file it opened is the one its job's
  hash names: size and modification time equal the scan's location row before and
  after the read (or a rehash equals the hash), and an online-only file is never
  downloaded by the worker. On a mismatch nothing is stored and the hash stays pending.
  A downloaded placeholder joins an item only by content (C22). Every such worker gets
  tests that replace the file between scan and extraction and between queueing and
  running, and check that nothing attaches to the wrong book.
- **Hostile files are parsed out of process.** A failed allocation or a stack overflow
  aborts a Rust process, and `catch_unwind` does not help, so the parsers that allocate
  or recurse on what a file says run in helper processes, never in the app:
  - *PDF*: PDFium in `archivist-render` (covers, §3; the reader, §9.1; and `--info`:
    `--pdfium <lib> --info --input <pdf> [--text-chars N] [--text-pages N]
    [--max-bytes N] [--timeout S]` prints one JSON line `{"ok":true,"pages":N,"title":…,
    "author":…,"subject":…,"keywords":…,"creator":…,"producer":…,"text":…}`, values
    without control characters and at most 4096 characters, text only when asked for (at
    most 100 000 characters), with the one-shot exit codes; `thumbs::render::info`).
    `--text` (for the search index, `docs/indexing.md` §3: `--pdfium <lib> --text
    --input <pdf> [--max-bytes N] [--timeout S]`) streams JSON lines without a limit on
    the whole book: a header `{"ok":true,"pages":N,"labels":bool}`, one line per page
    `{"page":n,"label":"195","chars":C,"text":…}` (`n` the physical 0-based index, label
    left out when there is none, PDFium's text with control characters other than
    newline and tab removed and nothing else changed, at most 200 000 characters a page,
    `truncated`/`failed` when cut or unreadable) and an outline line
    `{"outline":[{"title":…,"depth":d,"page":p},…]}` (at most 10 000 entries, 16
    levels, 500 characters a title). Same exit codes; its watchdog allows `--timeout`
    until the document is open and then `timeout × (1 + min(pages, 20 000) / 60)` for
    the whole run. `thumbs::render::pdf_text` reads it line by line (8 MB a line at
    most, 8 lines queued), hands each page to a callback (which may stop it) and maps
    the outcome like `info`: a broken answer (too long, not JSON, pages out of order,
    exit 0 without the outline) is a crash, ours or its watchdog a timeout; `.slow` and
    crash marks are left to the index worker. There
    is no PDF parser in the app any more (lopdf, whose `/W` widths, object-stream
    inflation and recursion were unbounded, is only a test dependency).
  - *RAR and 7z*: the archive helper (`extract::unpack`). The app and the CLI host it
    themselves: their `main` calls `archivist_core::unpack::init()` first, which serves
    one request and exits when the process was started with `--archivist-unpack <path>`,
    and otherwise registers the running executable as the helper (tests use the
    `archivist-unpack` test binary through `unpack::set_helper`; unit tests of the core
    parse in-process). One process per request (`list`, `solid`, `read`, `run`: one JSON
    line on stdin, a JSON line and the entries' bytes on stdout), at most 4 at once, killed
    with its process tree after 60 s, limited to 1 GiB of committed memory (Windows Job
    Object; Linux: 2 GiB of address space, set by the helper itself; macOS: no limit,
    only the isolation), the caller's byte budget taken after the size line and before
    the bytes are read, answers checked against what was asked. A helper that dies or
    answers nonsense makes the archive unreadable ("reading this archive stopped the
    archive helper"), cached like any damaged file; a timeout or a helper that cannot
    start is an I/O error, retried later. RAR dictionaries above the memory limit cannot
    be read.
  - *In-process* stays only what is bounded before it allocates: ZIP (directory size
    and entry count checked from every end record first, entries capped and taken from
    the byte budget), XML, and image decoding (dimensions and pixel bytes checked before
    the buffer is made).
  - "Attempting" markers remain for what still runs in-process:
    `.archivist/attempts/<hash>.extract` (holding `CONTENT_VERSION`) is written before a
    file's content is parsed and removed after; a marker left by a process that died is
    first only a suspect (review C28: when the process dies for any reason, every
    worker's current file has a marker): the next attempt runs that file alone, with no
    other guarded attempt in flight (waiting at most a minute, else it runs alongside
    again and stays a suspect), and marks it `<version> solo`. Only a file whose solo
    attempt died too is recorded as having no metadata (reported: "reading this file
    stopped Archivist last time"), retried only when `CONTENT_VERSION` changes.
    Thumbnails use `<hash>.attempt` the same way (§3). The CLI wires Ctrl-C to the
    cancel flag of long operations (`interrupt::cancel_on_ctrl_c`; a second Ctrl-C quits
    at once), so an interrupted command ends cleanly and leaves no markers.
- **One byte budget.** Extraction, thumbnails and the reader take what they hold in
  memory at once (archive entries, images being decoded) from one process-wide 256 MB
  budget (`extract::BUDGET`); a request larger than the budget waits until it can run
  alone.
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
  are matched fuzzily (normalized Levenshtein, reordered words at most 0.95; ≥ 0.88, categories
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
  + different extension → `alt-format`, and the parsed volume, issue and year must agree
  (or be absent on both: `Batman 001 (2011)` and `Batman 001 (2016)` are two items).
  Chains of supplements (`X Maps Player.png` → `X Maps.pdf` → `X.pdf`) join their
  final owner. Only `auto`-grouped undecided items are joined; nothing is split
  automatically.
- **Folders of images** (every preset, after the rules above). The images (JPEG, PNG,
  GIF, WebP: `.jpg`, `.jpeg`, `.png`, `.gif`, `.webp`, the names the cover and page
  readers decode) that no product, shared stem or alternative format took are gathered
  per direct folder: two or more in one folder are one item; a single image stays an
  item of its own. Images next to other files (a CBZ, a PDF) still form their own item,
  each subfolder is a separate item, and images right in the library folder are left
  alone (that folder is the library, not an item). The image whose name says cover
  (a word `cover`, `folder` or `front`, digits allowed after it: `cover.jpg`,
  `00 - Front.png`, `cover2.jpg`) is the `main` file, else the first in natural order
  (`page2` before `page10`); the others are `page`s. The main image is the preferred
  file, so it is the cover. Joining follows the rules above: only undecided `auto`
  items are joined; an image whose item is decided or grouped by hand stays as it is
  unless that item already holds other images of the folder, in which case it is the
  folder's item and takes the others as late files (added for an accepted or filed
  `auto` item, offered for one grouped by hand, keeping its main image; a late image
  that would have been the main file joins as a page). A folder that is one item
  already keeps that item, whichever image is its main file now. "Split off" in review
  makes both items grouped by hand, so they are not joined again. An undecided folder
  item is titled after its folder (`_` and `.` as spaces), unless its title is no longer
  one a file name gave it. Its evidence reads the folder as the item's own name, like a
  product folder or a comic archive's file name: the folder's name gives the file name
  signals (`Saga v01` → series Saga, volume 1) and its parent folders are the path, so
  the folder is never taken for a series or publisher level; the main image's own name
  (`cover.jpg`) is not used. Existing libraries are joined by the next analysis where
  these rules allow. Every built-in preset except `custom` scans images (`jpg`, `jpeg`,
  `png`, `gif`, `webp`); an existing library scans them once its `[scan] extensions`
  lists them.
- **A lone image beside one file** (after folders of images): a single image left in a
  folder that holds exactly one other file joins that file's item as an `extra`
  (Calibre's `cover.jpg` beside the book's EPUB, a `folder.jpg` beside the one CBZ of a
  folder), so it is not an item of its own. With several other files in the folder it
  is not clear whose image it is, and it stays an item of its own.
- **Review API** (`Catalog`): `suggestions_list(filter, cursor, limit)` (keyset by
  confidence desc), `suggestion_get`, `suggestion_accept`, `accept_all(min)`,
  `suggestion_reject` (stores a `user` signal `rejected_path`; since M3 that exact path
  is never suggested again — the item stays in the inbox until new evidence leads
  elsewhere), `item_assign(uid, leaf, fields)` / `Library::item_assign_path`
  (user correction: `user` signals for that item only), `item_assign_with` /
  `item_assign_path_with` with `AssignOptions { teach }` (also adds the listed extracted
  values, from `teach_candidates(&suggestion)`, as aliases of the chosen nodes at their
  levels, unless a confirmed sibling owns the name; CLI `assign --teach`),
  `item_join`, `item_split`, `item_unplace` (take back an `accepted` placement: the
  item is undecided again; `Library::item_unplace` suggests again). Ontology: `node_create/rename/merge/confirm/reject`,
  `alias_add`, `node_find`, `node_resolve_path`, `ontology_tree` (counts of assigned and
  suggested items per subtree of the derived tree, §4.3), `ontology_rev` (bumped on every
  change). Renaming or merging into a node confirms it; the old name stays an alias. Re-analysis
  skips accepted/user-assigned/filed items and prunes proposed nodes nothing uses.
- **Review fixes.** One analysis runs group → resolve → write rounds in
  one transaction until nothing joins, no node is created and none is pruned (at most
  4), so nodes proposed in a round are vocabulary for the next exactly as they would
  be for the next analysis: analyzing twice gives identical results. A node analysis
  only proposed earns the known-node bonus only through agreement of other items in
  the same run, not by being in the catalog; only confirmed or seeded nodes do.
  Inferred or implied candidates never become aliases. Only a suggestion with a place
  makes an item `proposed`; the others keep their pre-filled fields in the `inbox`.
  Rejections are stored per type (`node_rejections(type_id, parent_id, alias)`, since
  v11 always parent 0: a value is rejected everywhere, §4.3) and only stop analysis from
  *creating* that name (a new value, template instance or seed entry) there; existing
  nodes still match, and an explicit `node_create` / `item_assign_path` / rename clears
  the rejection. Node inserts that hit a uniqueness constraint are `Error::Conflict`.
  `item_assign_path` takes an optional level when the name is known vocabulary there
  (`D&D/5e/Adventures` = system, edition, category). Decided (accepted or filed)
  auto-grouped products take new files from their product folder without changing
  their assignment; hand-grouped items are never changed. Normalization removes only
  Latin accents (U+0300–U+036F) and keeps other marks (`ガンダム` ≠ `カンタム`). The search
  index covers the names and aliases of the item's hierarchy path and is refreshed on
  assign, accept and node rename, alias, merge, move and reject. Extraction holds no
  PDF in memory (PDFs are read by the PDF helper, §6.5; archive entries come from the
  shared byte budget) and checks cancel per file.
- **Siblings follow a placement.** `Library::refresh_suggestions` (`analyze::refresh`)
  runs the group → resolve → write rounds again from the stored signals, without
  reading any file, so a place the user just created or confirmed is vocabulary for
  every undecided item: after "Black Cloak v01" goes under a new `Image › Black Cloak`,
  "Black Cloak v02" is suggested there (the series is known, its publisher inferred).
  `Library::item_assign_path` and `item_unplace` refresh themselves (`item_place` does
  not); the app refreshes in the background, see below. Results equal a full analysis.
- **The app suggests again in the background** (`resort.rs`): a placement answers at once,
  and the pass above runs 1.5 s after the last one (`library://suggested` when it is done).
  It gives way to every other use of the library, writing nothing until it is finished; an
  Organize preview makes an owed pass up first.
- **A missing upper level.** When a required level has no evidence (loose
  `The Invisibles v1 001 [Morrison & Yeowell].cbr` files, no publisher anywhere), no
  node is proposed (parent constraints) and the item stays in the inbox, but the
  suggestion's reasons still name what the deeper levels' evidence says (series
  "The Invisibles"). The app asks only for the missing level ("Choose a publisher"),
  creates `[publisher, series]` and the other issues follow through the refresh.
  An issue number right after a volume (`v1 001`, `v2 #3`) is no longer read as a
  title, and a comic's title shows both (`The Invisibles v01 #2`).
  An incomplete suggestion records the level it lacks (`suggestions.missing`, catalog
  migration v2; `Suggestion::missing`, also set when a place stops early, `D&D › 5e`
  without a category): it is capped at 0.3, never counted as confident,
  `accept_all` skips it at any threshold (`Suggestion::confident()` = complete and
  ≥ 0.8; the app's "look right" / "Accept N" use that flag, and the summary says
  "12 look right; 5 need a publisher"). A look-up's publisher (a `publisher` tag, or
  the `parent` of its series tag) fills the level like any other evidence, capped
  (§7.1): `Fishflies/` + ComicVine "Image" → `Image › Fishflies`, not sure.
- **Implied ancestors are not independent evidence.** A deeper known node implies its
  ancestor ("PF2e" → Pathfinder; a flat `Saga v03` → Image). When a node on that link
  is only proposed, the ancestor is an earlier guess (in the next round possibly the
  item's own look-up answer: `Fishflies/` spotted the proposed series Fishflies and
  "found" its look-up-given publisher Image in the folder, rating the item sure at
  0.96). Such an ancestor still fills a level nothing names, but it is ignored when the
  item names that level itself, and an item placed somewhere only because look-ups
  said so gives other items no "known" bonus there.
- **Second review (analysis).**
  - *Odd names.* A value whose normalized key is empty (`?`, `!!!`, `…`) is no
    candidate, and `item_assign_path` refuses it like `node_create`. Should a node insert
    still conflict, that item gets no suggestion this time instead of the whole run
    rolling back.
  - *Fuzzy stays fuzzy.* Analysis stores no alias from what matched (a value with
    another key only ever matched fuzzily), so a fuzzy match is capped at 0.7 in every
    round and run; `item_assign_path` reuses only exact matches.
  - *No inflation within a run.* Nodes analysis only proposed (this run or earlier) are
    no known names: they are not spotted in text and do not count as an exact folder
    name. A suggestion with no confirmed or seeded node in its path is capped at 0.79,
    unless embedded metadata (ComicInfo, OPF) or the user named every level, or a look-up
    service knows the title a video is clearly named after (never the name alone; a book
    whose OPF gives author and series stays bulk-acceptable, as in §6.1). An analysis
    that hits the round limit commits but says so (`AnalyzeReport::unsettled`).
  - *Rejections.* Checked against the node a value leads to, not the text, in every
    branch: another spelling of a rejected seed name, a deeper name implying it
    (`PF2e` → a rejected Pathfinder), template instances and spotted children. Tag sync
    does not recreate a rejected tag value (adding it by hand does, and clears the
    rejection). A rejection goes with its parent node (trigger
    `nodes_delete_rejections`, so a reused node id never inherits one).
  - *Late files* (review C9, module `attach`, table `attachments`). A file analysis
    joins to a decided, auto-grouped product is recorded as `added`; review lists it
    under "Added files" with *Looks right* or *Undo* (split off into an item of its
    own, grouped by hand). Items grouped by hand are still never changed: their late
    files are `offered` instead (*Add to item* joins, *Keep separate* marks the file's
    item as grouped by hand). `Catalog::attachments_list` (read only) and
    `attachment_decide`; app command `attachment_decide`, `Proposals.attachments`.
  - *Smaller.* New places and the assignment of `item_assign_path` are one transaction;
    undecided items with no file present or online lose their suggestion on analysis
    and `accept_all` skips them; unplacing a placeholder item drops its stored choice;
    Cyrillic `й`/`и` and `ї`/`і` stay distinct (`ё` still folds to `е`), and aliases
    stored from node names by the older normalization are renewed once
    (`meta.normalize_version`).
- **Measured:** the comics fixture (34 items, flat + organized + ComicInfo) and the
  TTRPG fixture (48 items) in `tests/analyze.rs` get every confident expectation right
  (29/29, 43/43) with all ambiguous items below 0.8; 20k items analyze in ~3.5 s
  (release, synthetic files).


### 6.6 Search inside books (phase 1a, 1b)

Module `index` in `archivist-core`; the full plan is `docs/indexing.md` (kept outside
the repository). Phase 1a built the core and the CLI; phase 1b adds the per-computer
switch with its estimate and one-time prompt, cleaning up indexes, the app's
background scheduling (below) and "Inside books" search (below and §9).

- **Content only, keyed by hash.** The index stores what is a property of a file's
  bytes: the cleaned text of every PDF page and of every section of an EPUB or
  plain-text / HTML file (zstd-compressed), page labels, outline headings, the outline.
  Place, tags, title, file type and reading status are never copied: a search resolves
  its filters in the catalog first (`Catalog::content_states(Some(&ContentFilter))`:
  the browser's `ItemFilter` SQL plus reading status and items) to a set of content
  hashes, then searches only those. Renames, re-tags and hierarchy edits need no index
  change.
- **Where.** Per library on this computer, never roaming and never in the library:
  `home::index_dir()` (`%LOCALAPPDATA%\Archivist\indexes`, macOS
  `~/Library/Caches/Archivist/indexes`, `$XDG_CACHE_HOME/archivist/indexes`;
  `<ARCHIVIST_HOME>/indexes` in tests), folder `<library id>`. `owner.json` records the
  root: a moved library keeps its index, a copy (both roots hold the id) gets
  `<id>~<8 hex of its root>`. `indexing.json` next to `indexes/` is the per-computer
  switch (library id + root; off by default). `write.lock` is the index lock: one
  writer at a time (`Error::IndexBusy`), any number of readers.
- **Store** (`text.sqlite3`, `index::store`): `meta` (library id, schema,
  `INDEX_VERSION`), `docs` (one row per hash: its current generation, kind,
  `TEXT_VERSION`, units, characters, language, OCR count), `gens` (last generation per
  hash, never reused), `units` (per page or section: number, label, outline heading,
  characters, compressed cleaned text, its running heads, `quality` ok / poor,
  `needs_ocr`, and for a section its spine index and `char_from` / `char_to`),
  `outline`, `outcomes` (declined or crashed per `TEXT_VERSION`), `queue`
  (priority, reason, `not_before`, a `slow` mark for 4 × the time limit), `orphans`.
  Writing a generation is **one transaction** with the engine's rows: the old
  generation's rows go and the new ones arrive together, so search never sees half a
  book and a crash before the commit leaves the old generation searchable.
- **Engine** (`index::engine::SearchEngine`, decided in `docs/indexing.md` §10 Q7):
  add the units of a generation inside the caller's transaction, remove a hash, search
  a parsed query with an optional hash filter (ranked `(hash, gen, page)` hits, never row
  ids), size, rebuild from stored text, maintain. A unit is added with its searchable
  text (running heads left out), its outline heading and a weight. `index::fts::Fts5Engine`:
  two contentless FTS5 tables (`unicode61 remove_diacritics 2`, and with `porter` for
  English stemming), each with a `body` and a `heading` column (a word may match
  either; BM25 weighs the heading 2 ×), row id `docs.id << 20 | page`; BM25 of the
  stemmed table plus 1.5 × that of the exact one when the page matches exactly too,
  multiplied by the unit's weight from `fts_weight` (0.25 for a poor page) (both matched in full and
  joined: `tools/index-bench/RESULTS.md`); phrases checked on the exact table; typo
  fallback through a vocabulary with a trigram index (rebuilt after a pass), used only
  for a word that matches nothing. A conformance suite (`index::conformance`) runs
  against the trait. `INDEX_VERSION` changes rebuild the engine from stored text.
- **Query** (`index::query`): words (all on one page, stemmed), `"phrases"` (exact),
  `-word` / `-"phrase"`, `a OR b`; parsed into Archivist's own tree, every token
  quoted when compiled, so no user text reaches FTS5's parser.
- **Clean-up** (`index::clean`, `TEXT_VERSION` 2), per PDF, in this order. NFKC, soft
  hyphens, zero-width and control characters removed. *Storefront watermarks*: a line
  among the 3 first or last non-empty lines of a page that repeats (digits replaced, case
  and spacing ignored) at the edge of more than half the pages (at least 2) and holds an
  e-mail address, an order / transaction / invoice number or "licensed to" / "prepared
  for" / "purchased by" is removed everywhere in the document; only the count is kept
  (`docs.watermark_lines`). *Hyphenation*: a line ending in `<letter>-` followed by a
  lowercase letter is joined unless the hyphenated form is more common in the same book.
  *Running heads*: a line among the 2 first or last non-empty lines that repeats (digits
  replaced) at the edge of more than half the pages, or of more than half of the even or
  of the odd pages (at least 3 of them), in a document of at least 4 pages, stays in the
  stored text but is left out of the engine and of snippets (page numbers are caught by
  this too). *Quality*: with at least 50 non-space characters, a page is poor when over
  5 % are private-use or U+FFFD characters, under 60 % are letters or digits, or under
  half of its tokens look like words or numbers; poor pages are `quality = 'poor'`,
  `needs_ocr` and weighted 0.25. Pages under 100 characters are `needs_ocr`. Reading
  order stays PDFium's. EPUB and text sections get NFKC, collapsed whitespace and the
  quality score.
- **EPUB and text sections** (`index::sections`): read in this process. An EPUB's spine
  documents (an HTML or text file is spine 0) are cut at block boundaries into sections
  of at most 8,000 characters (an `h1` / `h2` starts a new one; a longer block is cut at
  whitespace); each records its spine index and `[char_from, char_to)` in UTF-16 units of
  that spine document's text content (text and CDATA under `<body>` in document order,
  without `script`, `style` and what the reader's sanitiser drops with its content), the
  text the reader's `textNodes` and foliate's search walk. `h1`–`h3` give the heading
  path and the outline. The book is read one spine document at a time, so its own size
  doesn't matter. Limits: the ZIP directory limits, 10,000 spine items, 32 MB per spine
  document; spine documents listed in
  `META-INF/encryption.xml` decline the book (DRM).
- **Worker** (`index::Worker`, on `ReadOnlyLibrary` + the index lock; never writes the
  catalog). Reconcile: a hash is live with a `present` or `pending` location; indexed
  hashes that are not (missing, excluded, superseded, no item) are orphaned — not
  searchable, purged after 30 days (`ORPHAN_RETENTION`); PDFs, EPUBs and plain-text /
  HTML files (`index::text_kind`) with a present location and no text at this
  `TEXT_VERSION` (nor an outcome) are queued: books whose reader position was saved in the
  last 90 days first (`ContentState::read_at`, from `reading_progress`), most recent
  first, then small files first. Verified
  read (D6.3): a present location whose size, mtime and file key match the catalog,
  `cloud::ensure_local` before the helper (an online-only file is skipped, stays queued,
  never downloaded), `thumbs::render::pdf_text`, then the same stat and a BLAKE3
  re-hash that must equal the queued hash; a mismatch stores nothing and sets
  `not_before`. Helper outcomes: declined → `outcomes`; crashed → `outcomes` until
  `TEXT_VERSION` changes; timed out → stays queued with 4 × the limit; unavailable or no
  renderer → PDFs stay queued (EPUBs and text files are still read). EPUBs and text
  files: `cloud::open_local` (never downloads), inside an attempting marker
  `<index folder>/attempts/<hash>.attempt` (a file that stops the process while read
  alone is recorded `crashed`), with their memory from `extract::BUDGET`; unparseable →
  `declined`, an I/O error → stays queued. Cancel is checked between documents, pages and
  spine documents.
- **Search** (`index::search`): the limit counts books (default 50 books × 3 pages;
  200 pages fetched, doubling while books are missing), hits grouped by item, the same
  content at several paths is one hash; each page carries a snippet (~300 characters of
  the searched text around the matches, with highlight ranges), its heading, a present
  path of that exact file, a citation (`b3:<full hash>#p=<physical page>`, label
  alongside, or for an EPUB / text section `b3:<full hash>#spine=<s>&char=<offset of the
  section's start>`, serialized with the reader's `{page}` / `{spine, offset}`), the
  number of matched words on the page, the media type and how many locations share the
  content; each book carries its assigned place. `index::page` returns a cited page's,
  or the section holding a cited offset's, stored text; `index::parse_citation` reads
  both forms.

- **Managing indexes** (`index::manage`). *Estimate*: PDFs and EPUBs with a present
  location; pages from the PDF info page count (`Catalog::page_counts`, the `pdfinfo`
  `page_count` signal), else the file size (300 KB a page for a PDF, 3 KB for an EPUB, at most 1,500 pages a file);
  times 4,400 bytes a page (the FTS5 measurement, 4.26 KB, plus row overhead) and 6,000
  pages a minute (the smoke test read about 14,500 a minute in the foreground; the app
  reads at low priority on slower computers too). Once this computer's index of the library
  holds 200 pages, its own bytes per page replace the default; `manage::record_speed`
  (after each pass, app and CLI) does the same for pages a minute (`meta`
  `measured_pages` / `measured_millis`). *One-time prompt*: TTRPG and Books libraries with
  any PDF or EPUB here, other libraries with at least 20 such files or 2,000 estimated
  pages, never Comics; shown while indexing is off and the prompt was never answered
  (`Switch::prompt_dismissed` in `indexing.json`; turning on also sets it). *Every index on
  this computer* (`manage::Indexes`): folder, library id and root from `owner.json`, the
  library's name (its `library.toml`, else the recent list), size, last opened
  (`opened.json` in the folder, written by `manage::touch` when the app opens the library or
  the CLI uses the index; else the newest file's time). Deleting one or all takes the index
  lock first (in use: `Error::IndexBusy`), deletes the database before the rest (so a
  reader holding it on Windows leaves a whole index), and turns indexing off for that
  library; `manage::turn_off(…, delete)` is "Turn off" with Keep or Delete. *90-day rule*:
  `Indexes::delete_unused` deletes indexes whose library was not opened for 90 days (the
  switch stays, so an index comes back when the library is opened again); the app runs it
  at start-up. *Delete unused text now*: `manage::purge_unused` purges every stored hash
  without a live location at once (inside an index the worker already records orphans,
  takes them back when a location returns, and purges them after 30 days). Readers treat
  a database whose tables do not exist yet as no index (a writer is creating it).
- **In the app** (`app/src-tauri/src/indexing.rs`). The shell only schedules the worker:
  one `IndexTask` per library opening, a pass on its own thread at background priority
  (`archivist_core::priority`: Windows background mode for the thread, and helpers it
  starts get below-normal priority, `nice` 10 on Unix), with its own `ReadOnlyLibrary` and
  the index lock; it never holds the library or the state mutex while it works. Triggers:
  the end of every scan that was not cancelled (a scan follows each opening), turning the switch on, an opening
  whose first scan is held back, after "Delete unused text now"; a trigger during a pass
  asks for one more pass. There is no resume-from-sleep hook; the next scan catches up.
  Pausing happens in the worker's progress callback, between books: the user's Pause, and
  while a scan, Organize or look-up runs (checked with a `try_lock` of the state, never
  blocking). Another process holding the index lock: the pass waits and tries again every
  30 s (`phase: "waiting"`). Dropping the `OpenLibrary` (switching, closing, a takeover,
  `app_prepare_update`) detaches its events and stops and joins the pass. Events
  `index://progress` carry the session; pages are counted from the queue the reconcile left
  (`manage::coverage`). Without a renderer PDFs stay queued and the pane says so.
  Settings › Search inside files shows the estimate, Turn on / Turn off (Keep or Delete,
  with the size), pages read, files waiting online, books that look scanned, the space all
  indexes take with Delete (one or all) and "Delete unused text now"; the library shows
  "Reading the text of your books… 1,240 of 14,800 pages" with Pause (hidden while a scan,
  Organize or look-up shows its own progress) and, after a scan, the one-time prompt.
  Forgetting a library from Recent offers to delete its index (`index_for_root`, only for
  roots on the recent list). The Windows uninstaller deletes the indexes
  (`docs/RELEASING.md`).
- **CLI.** `archivist index [dir] [--on|--off [--delete]] [--status] [--estimate]
  [--purge-unused] [--json]` (a pass with progress; refuses while indexing is off on this
  computer), `archivist index --list | --delete-all | --delete-old` (every index on this
  computer, no library needed), `archivist search [dir]
  <query> [--place D&D/5e] [--tag group=name] [--type PDF] [--reading read] [--status …]
  [--item <uid>] [--books N] [--pages N] [--json]`, `archivist page [dir] <hash> <page>`
  or `<citation>` `[--json]`. All three use the read-only handle, so they work while
  the app has the library open. `search --json` gives what the app's "Inside books"
  gets, plus an `indexing` note (`{indexed, eligible}`) while files still wait for
  their text.
- **App** (`search_inside`, `app/src-tauri/src/search.rs`): reads the root under the
  state lock, then opens the library and the index read-only and searches outside it.
  Filters are the browser's view (smart list, place with what is under it), its tag
  filters (incl. `f:<type>`) and a reading status, never the title search; "more in this
  book" is the same query with one item. It answers `off` while search inside files is
  off on this computer, and results with an `indexing` note while files are still being
  read (files with no readable text count as done).
- **Tests.** The conformance suite and interrupted-write cases with simulated crashes
  before, inside and after the document transaction (unit tests); the phase 1a
  acceptance list with the fake helper (`tests/index.rs`: supplement citation, rename
  and move, catalog edits through a writing `Library`, replacement between scan and
  indexing and between queueing and running, eviction to the cloud, orphans and purge,
  latency on 4,000 pages); real PDFs through PDFium in `archivist-render/tests` (also the
  clean-up rules on real PDF text); the CLI while a writing `Library` holds the library.
  **Evaluation set** (`tests/index_eval.rs`, run by `cargo test`): a licence-clean
  corpus built in the test — a rulebook through the fake helper with a running head,
  page numbers, a storefront watermark, split words, a ligature and a garbage page; an
  EPUB built in memory; a plain-text file — with known query → page / section answers
  (recall@3 must be 1), watermarks never shown, running heads not hits, EPUB citations
  whose range holds the words; plus recently opened books first, a crashing EPUB
  recorded once and a damaged EPUB declined. Each clean-up rule also has unit tests with
  negatives (`index::clean`).

### 6.7 Movies and TV shows

A library whose levels name a `movie` or a `show` is a video library (`video::Shelf`), and
its files are read by rules of their own (`video.rs`, `analyze/video.rs`) instead of the
ones for books.

- **Names.** `Inception.2010.1080p.BluRay.x264-GRP` is a title, a year and release words
  (resolution, HDR and source are kept as the quality; the rest is dropped). Episodes are
  numbered `S01E02`, `S01E01-E02`, `1x02`, by date (`2024-03-01`), or by a number alone
  below a show's folder, which is a guess and never accepted in bulk. In a season's folder
  `02.01 - The Eyes` is season 2, episode 1, and `201` is episode 1. Below a show's folder
  a number right behind the show's name counts too (`Avatar 310 - 311`, `Universe 01 of
  10`), as do `Part 3`, `Session 03` and `1.3 -`. The show comes from
  the folder above a season's folder, else from the file name. A folder names the show for
  all its seasons: `Barry (2018)` in the files below `Barry/` is `Barry` (the year still
  goes to TMDB), and so is a shorter or abbreviated name (`video::agrees`: `MS ZETA Gundam`
  below `Mobile Suit ZETA Gundam`), but a name with a word more is another show
  (`Stargate Atlantis` below `Stargate`). Folders of one episode (`EP01 - Title/`), for
  extras and what is in them never name a show.
- **Items.** One per movie, holding its versions (`1080p`, `2160p`, a director's cut) and
  parts (`cd1`, `cd2`); one per episode; one per extra of a show. Files of one folder that
  only seem to have the same episode number (nothing spells out `S01E02`) are versions
  only when their titles agree. An undecided item that holds several movies or episodes
  (joined by an older version) is taken apart by the next scan (`Group::take_out`). A file belongs to the
  video it is named after (`Heat.en.srt`, `Heat-poster.jpg`), else to the movie whose own
  folder it is in (`Subs/`, `Sample/`, `poster.jpg`): one named after the movie, or with no
  other movie in it or below. A subtitle, picture or `.nfo` for an episode's number belongs
  to that episode (`Subtitles/English/Part 1.srt`); pictures and notes about a season or
  show belong to its first episode and are not moved with it
  (`video::belongs_to_episode`). Several movies in one folder take only what is named after
  them. A scan groups as it goes (`analyze::group_videos`), so subtitles are not listed as
  items while it runs.
- **Files many releases share** (the same advert or subtitles). The content belongs to one
  movie (§4), but every folder has its own copy: movies are never joined through one, the
  copies are no duplicates and put no movie in another one's folder
  (`bulk::SHARED_SQL`), and filing takes each copy along with the movie it lies beside
  (`plan::share_files`). The other movies' Details don't list it.
- **Show-level files** (`poster.jpg`, `tvshow.nfo`, `season01-poster.jpg`) belong to no
  episode: the TV preset ignores them, so they are neither catalogued nor moved. They
  still serve as covers.
- **`.nfo` files** (Kodi, Jellyfin and others; `extract/nfo.rs`) give the title, year,
  season and episode, genres, director, cast, collection, studio or network, age rating
  and running time, and rank above file names.
- **Titles** are "Inception" and "The Wire S01E02 - The Detail", also with organizing off.
- **Filing** renders the template once per video, with the quality, cut and part of that
  file. What belongs to a video goes with it: named after it keeps its ending on the new
  name, everything else keeps its place in the movie's folder; beside an episode, which
  shares its folder, it is put behind the episode's name (`plan::companion_target`). Extras of two seasons with one name get their season in
  front (`plan::tell_extras_apart`). An extra's title is its file name without the
  show's name in front and release words (`video::extra_name`); its file keeps its name.
- **Covers** are the pictures beside a video, `<name>-poster`, `poster`, `folder`, `cover`
  first, then the season's and the show's. The video itself is never opened. "No picture"
  is remembered for 10 minutes only, since one can be added without the video changing.

## 7. Tag providers

Anything beyond built-in extraction (online databases, LLMs, custom scripts) plugs in
through **one generic interface: a file goes in, tags come out.** Providers produce
*signals*, never decisions; their output flows through the normal resolution (§6.2)
and review (§6.4) steps like any other evidence. Code: `crates/archivist-core/src/providers/`.

### 7.1 Interface

```rust
pub trait TagProvider: Send + Sync {
    fn id(&self) -> &str;                      // "openlibrary", "llm-local", …
    fn version(&self) -> &str;                 // bump to invalidate cached results
    fn accepts(&self, media_type: &str) -> bool;
    fn tag(&self, req: &TagRequest) -> Result<TagResponse>;
    fn wants(&self) -> Wants { … }             // absolute path? text chars? known names?
}
```

```jsonc
// TagRequest
{
  "hash": "b3:9f2c…",
  "path": "D&D/5e/phb.pdf",                   // absolute for command providers only (D1)
  "name": "phb.pdf",
  "media_type": "application/pdf",
  "library": {
    "type": "ttrpg",
    "levels": ["system", "edition", "category", "product"],
    "known": { "system": ["D&D", "Pathfinder"], "edition": ["5e", "2e"] }  // ≤ 200 per level, ≤ 500 total
  },
  "signals": [ { "key": "title", "value": "Player's Handbook", "source": "pdfinfo" } ],
  "text": "…"                                 // only with send.text_chars > 0
}

// TagResponse
{
  "tags": [
    { "type": "system",   "value": "D&D",             "confidence": 0.95 },
    { "type": "edition",  "value": "5e", "parent": "D&D", "confidence": 0.9 },
    { "type": "category", "value": "Core Rulebook",   "confidence": 0.8 },
    { "type": "genre",    "value": "Fantasy",         "confidence": 0.7 }
  ],
  "fields": { "product": "Player's Handbook", "year": "2014" }   // optional; numbers allowed
}
```

Answers are validated (`TagResponse::from_json`): at most 100 tags and 50 fields, tag
types and field names at most 64 characters, confidences in 0..=1 (missing = 0.5),
values trimmed and clipped to 300 characters, empty tags dropped.

Each tag becomes a signal with `source = provider:<id>` and `key = type` (confidence
clamped to ≤ 0.95); a tag's `parent` also becomes a signal for the level above unless
the answer tags that level itself; each field becomes a signal (confidence 0.6). Tags
whose type is a schema level feed the hierarchy; fields like `year`, `isbn`,
`series_index` fill the suggestion's fields; a provider's `title` is used for books
without an OPF title. Other types become tags when they name an active tag group
(§4.2): applied right away, labelled with their source (`provider:<id>`), removable one
by one or all at once per source. A tag value only a look-up names is created as a
**proposed** node (review P6), not a confirmed one; another source naming it (the file
itself, the user) confirms it, and seed spellings are confirmed anyway. (Showing these
proposed tag values for review in the Review screen is still to do.) Level values are
matched against existing nodes and aliases; unknown ones become *proposed* nodes in
review.

**Capped confidence.** In resolution (`analyze/resolve.rs`) providers rank like folder
evidence (between embedded metadata and file names). A level that only look-ups name
(the whole level: several look-ups agreeing, or a look-up plus what it implies through
nodes analysis only proposed, unless a folder, file name or embedded metadata names the
value too) is capped: at `PROVIDER_CAP = 0.7`, or at `PROVIDER_KNOWN_CAP = 0.72` when the
value names a **confirmed or seeded** node (review P6: an LLM is given the library's
known names, so echoing one must not reach "Sure"). Other items agreeing *only through
providers* earn no "known" bonus. A level capped at 0.72 keeps the overall confidence
(`0.7·min + 0.3·mean`) below `HIGH_CONFIDENCE` (0.8) for any realistic number of
levels, so provider output alone never makes an item bulk-acceptable; corroborating
built-in evidence (a file name, a folder) still adds up.

### 7.2 Provider kinds

| Kind | How it runs | Status |
|------|-------------|--------|
| **command** | `command = [argv…]`, no shell, in a fresh empty folder outside the library (relative arguments naming library files or folders are passed absolute; `ARCHIVIST_LIBRARY` names the library; `PYTHONDONTWRITEBYTECODE=1`, `NODE_PATH` unset; `PYTHONSAFEPATH=1` only for a script at the top of the library, so a script in a folder of its own, all of which is approved, can import its siblings). **The program** (review P2): a bare name (`python`) is the system's `PATH` search; a path inside the library is resolved by Archivist to the exact file that runs, Windows' rule included (`tools/tag` → `tools\tag.exe` when that exists; `run.bat` → `run.bat.exe` if there is one), must exist, is part of the approval hash, and is passed as a full path so the system adds nothing; an absolute path elsewhere must exist when it runs; a relative path climbing out of the library is invalid. Optional `files = [...]`: more library files or folders it loads (part of the approval, see §7.3). `TagRequest` JSON on stdin, `TagResponse` JSON on stdout. Timeout (default 60 s, at most 600 s, then the command and everything it started are killed: a Windows Job Object with kill-on-close that the process joins before it runs (created suspended, assigned, resumed), a Unix process group; leftovers are also killed when the command exits, and cancelling a run stops a running command at once), stdout ≤ 4 MiB, a non-zero exit is an error with an excerpt of stderr. No console window on Windows. | done |
| **llm** | OpenAI-compatible `POST {endpoint}/chat/completions` (`endpoint` usually ends in `/v1`), `model`, temperature 0, `response_format: json_object` (each dropped automatically when the server answers 400, as newer models take no temperature; `json_mode = false` turns the latter off). Claude is asked through its own Messages API (`POST {endpoint}/messages`, low effort), chosen by the host `api.anthropic.com` or `api = "anthropic"`: its OpenAI-compatible layer is meant for testing only. A refusal or a cut-off answer counts as a failed file. The app's "Add an AI model" offers OpenAI, Claude, Gemini, OpenRouter, Ollama and LM Studio by name (`providers::Service`: address, list of models) and any other address by hand. System prompt: a built-in one per library type (comics, ttrpg, books, generic) or `prompt = "…"` (`{type}`, `{levels}` expand); the user message is the `TagRequest` JSON. The answer's JSON object is taken out of code fences/chatter and validated; an invalid one is retried once with the validation error, then reported. Default timeout 120 s, concurrency 1. | done |
| **openlibrary** (built-in, books) | ISBN (10/13) from the signals → `GET {endpoint}/api/books?bibkeys=ISBN:…&format=json&jscmd=details` (default endpoint `https://openlibrary.org`, injectable for tests) → author, series (+ index), title, year, publisher, and the edition's first cover id (`details.covers`; `-1` means none). No key. Without an ISBN, or when the number is unknown there: `GET {endpoint}/search.json?title=…&author=…` with the title and author of the OPF, the user or a model (not a PDF's own, often junk); a result needs both the same (last name and first initial) → author, title, first year, cover. Files with neither make no request. One request a second. Sending title and author is part of the approval, so approvals from before that ask again. Can be enabled by id alone (`enabled = ["openlibrary"]`). **Covers** (§3, Thumbnails: only for files without a cover of their own): `GET https://covers.openlibrary.org/b/id/<id>-L.jpg?default=false` — by id, because Open Library rate-limits cover requests by ISBN (about 100 per 5 minutes per IP) but not by id; `default=false` makes a missing cover a 404 instead of a placeholder image. That host answers with a redirect to the Internet Archive (`archive.org/download/…`, then `ia<n>.us.archive.org/view_archive.php?…`), so the provider follows up to 4 redirects itself, each only over HTTPS to exactly `covers.openlibrary.org`, `archive.org` or a `*.archive.org` host without a port; anything else fails that cover with a plain error. The provider's own agent still follows no redirects, and the books API origin check is unchanged. With another endpoint (a mirror, the tests' mock) covers come from `<endpoint>/b/id/…` and may redirect only within its own origin. Cover downloads are spaced by a limiter (250 ms apart, at most 100 a minute; none for endpoints on this machine), a `429` holds it for `Retry-After`. Provider version `ol2-…` (answers cached before lack the cover id and are asked once more). | done |
| **metron** (built-in, comics) | Login (§7.3). `GET {endpoint}/api/series/?name=<series>` (≤ 3 pages, `next` followed only on the same origin) → `GET /api/issue/?series_id=<id>&number=<n>` → `GET /api/issue/<id>/` (title, credits, arcs, characters, teams, universes, imprint, series genres). Default endpoint `https://metron.cloud`. | done (mock-tested; not run against the live service) |
| **comicvine** (built-in, comics) | API key (§7.3), sent as `api_key=` with `format=json` and a `field_list`: `GET {endpoint}/api/volumes/?filter=name:<series>` → `GET /api/issues/?filter=volume:<id>,issue_number:<n>` → `GET /api/issue/4000-<id>/` (tags; `details = false` leaves it out); publisher and series start year from the volume. Default endpoint `https://comicvine.gamespot.com`. | done (mock-tested; not run against the live service) |
| Google Books | needs a key | TODO |

**Comic look-ups (metron, comicvine; `providers/comics.rs`).** Both take the series
name, issue number (else a file name's volume number, for collected editions; never
ComicInfo's `<Volume>`, which is the series volume), year and publisher from the
signals (user, then ComicInfo, then file name). Only the series name and the number are
sent (the consent text says exactly that); the year and publisher choose among the
answers on this computer. An item without a series makes no request. Only series whose normalized name equals the query's are
candidates (no fuzzy guesses); several are narrowed by series type (Metron: collected
editions for volume numbers), publisher, then year (the series ran in it; then the
latest started by then). Answer: `publisher` and `series` tags (series `parent` =
publisher), fields `issue` (or `volume`), `year` (cover year: the release year),
`title` (issues only), `writer`, `series_year` (the series' start year); and, when the
issue was found (and its year does not contradict the file's), the issue's tags at the
answer's confidence (§4.2), at most 25 characters, 10 artists, 8 genres, teams and
concepts, 6 writers and arcs, 4 universes: Metron from the issue detail it reads anyway
(`credits` by role: writers, and pencillers/inkers/colorists/artists as artists;
`series.genres`, `arcs`, `universes`, `imprint`, `characters`, `teams`), ComicVine from
`/api/issue/4000-<id>/` (`person_credits` by role, `character_credits`,
`team_credits`, `story_arc_credits`, `concept_credits`): one more request per issue
found, to the `issue` resource, which has its own hourly allowance (200), cached with
the answer; `details = false` in `[providers.comicvine]` turns it off. Provider
versions are `metron2-…` and `cv2-…`: answers cached before lack the tags, so asking
again refreshes them; nothing asks again by itself. Series are named without a year (`Batman`), like file
names and ComicInfo, unless the library already knows `Batman (2016)`. Confidence: exact
name, one candidate, issue found, cover year within ±1 of the file's: 0.9 (0.85 without
a year); chosen among several: 0.8 (0.7 without a year); series without the issue: 0.6;
a contradicting cover year: 0.5 and no issue fields; several and nothing to tell them
apart: 0.5, the name and a shared publisher only. Resolution caps these at 0.7 unless
they name known nodes (§7.1). Series look-ups are memoized per run (fifty issues of one
series cost one series request); answers are cached per content hash and query (series,
number, year, publisher; §7.3), so a corrected file name or ComicInfo asks again while a
move does not. Concurrency is always 1. User-Agent
`Archivist/<version> (+https://github.com/bitnook-cc/archivist)` (all HTTP providers).

**Rate limits** (`providers/limit.rs`, per run, not persisted, shared by the worker
threads): a sliding-window log per limit plus a minimum gap. Metron: 20 / minute and
5,000 / day (Metron's own documentation, `api/RATELIMIT.md`; the brief said 30 / 10,000,
the lower published defaults are used), 250 ms apart, and its `X-RateLimit-*-Remaining:
0` / `-Reset` headers are followed. ComicVine: 200 / hour per resource (`volumes`,
`issues`) and at least 1 s between requests. A `429` (or ComicVine's `420`) holds every
limiter for `Retry-After` (default 60 s, at most a day) and retries up to 3 times; a wait over 2 minutes
(a used-up hourly or daily allowance) fails that file at once with "…'s request limit is
used up for now; try again in 37 min" instead of blocking the run. Endpoints on this
machine (tests, mirrors) are not throttled. ComicVine's `status_code` 100 (bad key) and
107 (limit) become plain errors. The ComicVine key travels in the URL, so it is redacted
(`[redacted]`, also URL-encoded) from every error text.

**TMDB** (`kind = "tmdb"`, `providers/tmdb.rs`; listed by the Movies and TV presets):
`/3/search/movie`, `/3/movie/<id>`, `/3/search/tv`, `/3/tv/<id>` and
`/3/tv/<id>/season/<n>`. Needs a free key: an API key travels in the URL and is redacted
like ComicVine's, an API read access token goes in the `Authorization` header. It is
asked with the title and year, or the show, season and episode, from the user's own
place, else the `.nfo` (whose TMDB or IMDb number is used directly), else the name. A
result counts when it is called that, with a year at most one off: 0.9 for the same year,
0.8 one off, 0.8 / 0.6 without a year (one or several of that name). Called that means
(`providers/titles.rs`): an equal title or original title; else (at most 0.8) the same in
another spelling (word breaks, `ue` for `ü`, masked letters: `F_ck` = `F**k`), a show of
the country named (`The Office (UK)`), or another title TMDB lists for one of the first 5
results (`alternative_titles,translations`; `A (B)` and `A - B` need both).
A movie may carry the name of its TMDB collection and a number
(`James Bond 007 Dr. No`, `Resident Evil 2 - Apocalypse`): it is searched for without up
to 4 words in front, and what is left without them has to be its title. When
the show isn't found, the other of the folder's and the file's name is tried, but a really
different one only when the year is known, since it could be another show. A show found in any of these ways
keeps the library's name for it, so it stays one show. "Don't know" answers carry the
matching's version in their cache key (`TagProvider::unknown_key`): when it learns
something, only those files are asked about again. Answers carry the year, running
time, episode title and air date as fields and genres, director, 10 cast members,
collection, studios or network, age rating and language as tags. The poster is fetched
from `image.tmdb.org` for videos without a picture of their own. A show and a season are
asked for once per run. At most 100 requests in 10 s. The app shows the notice TMDB asks
for in Settings › Look-ups.

Text excerpts (`send.text_chars`, default 0, max 20000): the first 3 pages of a PDF
read by PDFium in the PDF helper (`--info --text-chars`, §6.5; none without a renderer),
the start of a plain-text file; other formats
send file name and metadata only. `send.page_image` is accepted but not supported yet.

HTTP uses `ureq` (blocking, rustls; no async runtime in core) with a global timeout,
**no redirects** (a redirect could carry the request and its key elsewhere), and no
proxy for loopback endpoints.

Common table keys: `kind`, `timeout` (s), `concurrency` (1–8; default 2, LLM 1),
`media_types` (default all), `version` (bump to drop cached answers), `send = {
text_chars, known }` (`known` = include the library's names, default true).

### 7.3 Consent, secrets, running

- **Per-machine consent (review D1).** Definitions live in `library.toml`, so a library
  still describes itself, but a provider runs only after *this machine* approved it.
  Approvals are stored outside every library, as `provider-approvals.json` in the
  per-user settings folder (§3, next to the machine id; `Approvals` in
  `providers/consent.rs`), keyed by **library id, provider id, the library's folder on
  this machine (canonical; case-folded on Windows) and config hash**. The folder is part
  of the key so a copy of a library elsewhere (same id, same config) does not inherit
  the approval (review P9); a moved library asks again. Approvals written before the
  folder was recorded match no folder and show as changed.
  The config hash is blake3 over the provider id and its `[providers.<id>]` table in a
  canonical form (key order and formatting do not matter) plus, for command providers,
  the code they can load from the library: the whole folder tree (recursive, sorted,
  path + content) of every argument that names a file or folder inside the library
  (`tools/tag.py` covers all of `tools/`, so an edited `tools/helper.py` it imports
  counts), and every entry of `files = [...]`. Bounded by 2,000 files and 50 MB (over
  the bound the provider is invalid, with a plain error); a script at the top of the
  library must be listed in `files` itself, and a folder argument may not be the
  library. Interpreter flags that load library code by name (`python -m tools.tag`,
  `node --require/-r/--import/--loader`) are refused unless that code's folder is
  declared in `files`. **Nothing outside the library is touched** (review P1): every
  argument and `files` entry is classified by its text alone (`config::library_rel`:
  `.`/`..` resolved lexically; an absolute path counts only when it starts with the
  library's own path; on Windows UNC paths, drive-relative paths and `a:b` streams never
  do), and only paths inside the library are looked at, without following links (a link
  or junction on the way, or inside a hashed folder, makes the path not a library path
  or the provider invalid). So listing look-ups, which hashes, never makes Windows
  contact a `\\host\share` a received `library.toml` names. A script changed by a sync
  needs approval again. The hash is
  recomputed right before every command start and must still equal the approved one
  (a script changed during a run is refused, not run), and the command runs outside the
  library (§7.2), so a stray `json.py` next to the library's files cannot shadow a
  standard module. A changed
  config is unapproved (`ProviderInfo.changed`) and asks again, showing what will run
  (`runs`) or where data goes (`origin`/`endpoint`) and what is sent (`sends`,
  `summary`). `approve` takes the hash the user was shown and refuses if the config
  changed meanwhile. `[providers] enabled` is the order and an intent, never
  permission; `[providers]` is read straight from the file each time, so what is
  checked is what runs. Opening a library someone else made never runs its commands or
  sends its data anywhere by itself.
- **What the consent says** (review P3, P7). `sends` is generated from the same list of
  request fields the request builder fills (`request_fields`, `field_text`; a test
  serializes a full request and checks that every field is named): for command and LLM
  look-ups the path, file name, file type, everything Archivist knows about the file
  (folder and file name, details read from it, the user's own corrections), a
  fingerprint of the content, the kind of library and its levels, known names (unless
  `send.known = false`) and text (when asked for). Commands are described as running
  in a temporary folder. Control characters and Unicode direction overrides in anything
  shown (`runs`, `summary`, errors) become `�`, so `library.toml` cannot rewrite the line
  being approved in a terminal. "On this computer" means the host *is* `localhost` or
  parses as a loopback IP address (`secrets::is_loopback`, shared by core and app;
  `127.0.0.1.example.com` is not).
- **Native confirmation in the app** (review P4). The page cannot approve by itself:
  `provider_allow` shows a native OS dialog (tauri-plugin-dialog, from Rust) whose text
  the shell builds from the core's description of the definition as it is now (what
  runs or where data goes, what is sent); the page only names which look-up and the hash
  it showed. Only "Allow" in that dialog approves, and only the definition the dialog
  described (`approve_at` re-checks the hash). A script in the webview can raise the
  dialog but cannot answer it, read it or change its text; the webview has no
  permission to call the dialog plugin itself. The CLI asks on the terminal (`--yes`
  skips it).
- **Secrets.** API keys and logins live in the OS keychain (`keyring`: macOS Keychain,
  Windows Credential Manager), service `archivist`, account = the endpoint's **origin
  and path** (`secrets::key_scope`, review P5: `https://gateway.example/v1/me`; scheme +
  host + non-default port + path without trailing `/`; user info, queries, fragments
  and `.`/`..` segments are refused). A provider looks up only the key of its own
  endpoint and sends requests only there, so a `library.toml` that points it elsewhere,
  another host or another path on the same host, finds no key; the consent text names
  the whole endpoint. Keys are never sent over plain `http://` to another computer, and
  saving one for such an endpoint is refused (`may_send_key`); such a look-up is
  marked "not encrypted". Built-in services have no path, so their keys keep the origin
  as the account; an LLM key saved for an origin before must be saved again for its
  endpoint. Never in `library.toml`. Behind a `SecretStore` trait (`KeychainSecrets`,
  `MemorySecrets` for tests). What a look-up needs is `ProviderInfo.credential`:
  `none` (command, Open Library), `api-key` (`set_key`: ComicVine, required; LLM,
  optional) or `login` (`set_login(endpoint, user, password)`: Metron, required; stored
  as one secret `user:password` and sent only to its origin as HTTP Basic auth; a
  Metron API token saved with `set_key` is sent as `Bearer`). An approved look-up whose
  required credential is not saved is skipped with a reason
  (`ProviderReport.missing_credential`: `("metron", "needs your Metron login")`), never
  run and never an error per file.
- **Paths (D1).** `TagRequest.path` is absolute only for command providers; HTTP
  providers get the library-relative path.
- **When.** Never implicitly: analysis does not call providers. The app asks
  explicitly (`Library::providers_run(scope)`, scope `Inbox | Items(uids) | All`, e.g.
  "Ask llm-local about 34 unsorted items"), or after a scan when the library asks for
  it with `[providers] auto = true` **and this machine turned it on** (review P8:
  part of the per-machine consent, kept in the approval store per library and folder;
  `providers::auto`, `set_auto_here`; the app's switch and `archivist providers auto
  on|off` set both; the CLI `scan` honours it). A synced `library.toml` that flips
  `auto` starts nothing by itself.
- **Running.** Approved, enabled, valid providers run in `enabled` order (models last,
  see below) on each item's main file (preferred, else role `main`; duplicate content once), after bringing
  extracted signals up to date. Workers per provider = `concurrency`; each request has
  the provider's timeout. Failures are counted and listed (first 50), never abort the
  run, and are not cached. Answers replace the blob's `provider:<id>` signals; if any
  item's provider signals changed, analysis runs again (the normal suggestion path; no
  direct assignment). When nothing changed but some answer came from the cache, the
  suggestions are refreshed from the stored signals anyway (`refresh_suggestions`, no
  file read, no request), so a library whose suggestions were written by an older
  resolution gets corrected ones by asking again. Cancel stops the running commands at
  once (HTTP requests run to their timeout) and asks nothing more; after 3 timeouts in a
  row a provider is not asked about the rest of the run (`ProviderRunStats.stopped`, and
  a failure line saying so).
- **Models last** (`Run::ask_models`). An AI model says what a file is; the facts come
  from a service. The services that know what the library holds (`TagProvider::identifies`:
  TMDB for movies and TV, Metron and ComicVine for comics, Open Library for books) and
  scripts are asked first. A model is asked only about files none of those services
  matched, and not when one of them failed (it may know them) or when the file is nothing
  they list (a trailer: `TagProvider::subject`). The files of one show or comic series are
  one question; only the show's or series' name then counts for the others. The services
  are asked again with what the model said (signals of source `model`, in the request
  only; tags below 0.5 confidence are left out). A match is capped at 0.7, replaces the
  model's answer except for levels the service leaves out, and is also saved under the
  first question's cache key, so the model is not needed for that file again. Without a
  match the model's own answer is kept. In a library no such service covers (game books,
  custom ones) a model is asked about items that are neither filed nor suggested with high
  confidence, or about the ones the user picked. A second model is asked only where the
  first one had no answer.
- **Caching.** By `(hash, provider id, provider version, config hash + request
  inputs)` (review P9), so a changed model, prompt or endpoint never reuses old answers,
  and neither does a changed request: the request inputs are a hash of the request
  without its text (it follows from the content), without `library.known` and with the
  library-relative path; providers that use only part of the request key by that part
  (`TagProvider::cache_input`: Open Library the ISBN, the comic databases their query).
  So a corrected file name asks again; a duplicate file never triggers a second call,
  and a rebuilt catalog keeps its cache if `provider_cache` is preserved. Both parts
  live in the `config` column (`<config hash>|r:<hex>`), so no migration was needed;
  answers cached before this change are asked once more. "Don't know" answers are kept
  for 30 days, then asked again; `ProviderOptions { refresh: true }`
  (`Library::providers_run_options`, `archivist providers run --refresh`) ignores the
  cache.

```sql
CREATE TABLE provider_cache (
  hash     BLOB NOT NULL,
  provider TEXT NOT NULL,
  version  TEXT NOT NULL,
  config   TEXT NOT NULL,                    -- config hash | request inputs (§7.3)
  response TEXT NOT NULL,                    -- TagResponse JSON
  created  INTEGER NOT NULL,
  PRIMARY KEY(hash, provider, version, config)
) WITHOUT ROWID;
```

### 7.4 API and CLI (M7)

```rust
providers::configured(&Library) -> Result<Vec<ProviderInfo>>      // id, kind, enabled, approved,
    // changed, config_hash, runs, endpoint, origin, key_for (what a key is bound to),
    // local, sends, summary, has_key, credential (None | ApiKey | Login),
    // credential_required, account (Login: the user name), error
providers::approve(&Library, id, config_hash) -> Result<()>
providers::revoke(&Library, id) -> Result<bool>
providers::auto(&Library) -> bool                // library asks for it and this machine said yes
// *_in variants take a ProviderEnv { approvals, secrets } (tests, app settings); the
// *_at variants need no open Library, only what they use, so the app can list and
// approve while a scan or provider run holds the library:
providers::configured_at(root, library_id, &ProviderEnv) / approve_at(root, library_id, &env, id, hash)
providers::revoke_at(library_id, &env, id) / auto_at(root, library_id, &env)
providers::set_auto_here(root, library_id, &env, bool)   // library.toml + this machine
providers::{is_loopback, key_scope, may_send_key, printable, root_key}
// [providers] writer (toml_edit: comments, formatting and unknown keys kept; atomic):
providers::add(root, &ProviderDraft::{OpenLibrary | Metron | ComicVine
    | Llm { endpoint, model, text_chars }}) -> id   // built-ins: id = kind, added once
providers::remove(root, id) -> bool / set_enabled(root, id, bool) / set_auto(root, bool)
providers::set_key(endpoint, key) / clear_key(endpoint) / has_key(endpoint)
providers::set_login(endpoint, user, password)   // Metron; clear_key removes it too
// endpoints: providers::{METRON_ENDPOINT, COMICVINE_ENDPOINT, OPENLIBRARY_ENDPOINT}, or
// ProviderInfo.endpoint (an `endpoint` key in the table overrides them, for tests)
Library::providers_run(&mut self, &ProviderScope, &dyn ProviderSink, &AtomicBool)
    -> Result<ProviderReport>    // items, answered, providers[{id, asked, cached, failed, skipped, tags}],
                                 // not_approved, invalid, missing_credential, touched,
                                 // failures, analysis, cancelled
// providers_run_with takes a ProviderEnv; providers_run_options also ProviderOptions
// { refresh }. ProviderRunStats.stopped: why a provider was not asked about the rest.
```

`answered` counts the items some provider had an answer for (tags or fields), asked now
or taken from the cache, so a repeat run reports the same number; `touched` counts the
items whose provider signals changed. `sends` are plain phrases with thousands
separators ("up to 4,000 characters of the file's text"). Writing a definition never
approves it.

Progress: `ProviderProgress { phase: asking | analyzing, provider, done, total,
current_path }`.

CLI: `archivist providers [dir]` (list: status, what runs / where data goes, key),
`providers [dir] approve <id> [--yes]` (shows the summary, asks), `revoke <id>`,
`set-key <id>` (reads the key without echo, or from piped stdin), `set-login <id>
<user>` (reads the password the same way), `clear-key <id>`, `auto on|off` (run after
each scan on this computer), `run [uid…] [--all] [--refresh]`.

Tests (`crates/archivist-core/tests/providers.rs`, with a fake command provider binary
`archivist-fake-provider` and a std `TcpListener` mock server): an unapproved or
enabled-only provider does not run; approval is per library; a changed config needs a
new approval; failures, garbage and timeouts are counted; command providers get the
absolute path, HTTP providers the relative one; the LLM retry path; a key is not sent
to a different endpoint; Open Library against a mock; Open Library covers against a mock
(only the EPUB without a cover gets one, by id, through a same-origin redirect, re-encoded
into `-online-*.jpg`; a second run asks nothing; after clearing the thumbnails only the
cover is fetched again; a redirect to another host and a non-image are refused and
reported); a cache hit avoids a second call;
provider tags end up as reviewable suggestions, capped unless they name confirmed nodes.
Live ComicVine answers (cached in a real library) replayed through the fake (which can
answer per file name): `Fishflies/` → `Image › Fishflies` below 0.8 with no folder
evidence for the publisher, loose Invisibles issues → `DC › The Invisibles` with issue
fields, incomplete suggestions not accepted by `accept_all(0.0)`, two look-ups alone
capped at 0.7, a cached re-run that fixes stale suggestions without a request, and a
series-only library keeping the publisher as the clue's parent.
Metron and ComicVine against mocks: an exact match (DC › Batman with issue, year, title,
writer), Basic auth on every Metron request and a token as Bearer, three issues of one
series → one series request, a cached second run → no request, ambiguous and unknown
series → no issue request, a `429` with `Retry-After: 1` waited out and retried, a login
saved for metron.cloud not sent to another endpoint (skipped: missing credential), the
ComicVine key in every request's query and never in an error that echoes the URL, and a
new comics library listing both look-ups that do nothing until allowed and given their
credentials. CBR/CB7 (`extract::archive` unit tests, `tests/thumbs.rs`): RAR 4 and RAR 5
archives of stored files are built byte by byte in a test helper (the RAR tool cannot be
shipped) and committed as tiny fixtures in `crates/archivist-core/tests/fixtures/`
(`rar4.cbr`, `rar5-solid.cbr`, `comic.cb7` written by sevenz-rust2, `zip-named.cbr`; an
ignored test rewrites them); covered: listing, reading, the byte budget, encrypted
entries, the solid cap, truncated and lying headers (errors, no panics), covers and
ComicInfo through a scanned library, media types by real container. Compressed RAR data
is not covered by a fixture (only unRAR's own code decompresses it).

### 7.5 The assistant (MCP)

An MCP client the user runs (Claude Desktop, Claude Code, Codex, Cursor, VS Code, …) works
through the libraries on the user's own subscription: Archivist never calls a model itself,
and no API key is involved.

- **Server.** `archivist mcp` (CLI) or the app's executable with the same arguments
  (`archivist-app mcp`, before any window or single-instance check) speaks MCP over stdio
  (`mcp` module: JSON-RPC 2.0, one message per line; protocol 2025-06-18 and older). One
  server serves every library on the user's recent list, read again on every call, so a
  library added later needs no new set-up; `mcp <folder>` serves just that library. Tools:
  `list_libraries` (name, kind, folder, items left, whether files may be read), then, each
  taking `library` (a name, case ignored, or a folder; optional when there is only one):
  `library_info` (types, tag groups with the values in use, fields, progress, how to
  answer), `pending_items`, `get_item`, `read_item`, `tag_item`, `skip_item`, `search`.
- **Set-up** (Settings › Assistant, `mcp_clients` in the app): one row per client with
  whether it is found on this computer and whether it starts Archivist (`yes`, `no`, or
  `outdated`: an entry that starts something else, such as an older one-library set-up or a
  moved app). Add / Update writes the entry `archivist` = this executable + `mcp`:
  Claude Desktop (`claude_desktop_config.json`: on Windows the newest in
  `%LOCALAPPDATA%/Claude-Data/claude_*`, else the Microsoft Store package's copy, else
  `%APPDATA%/Claude`; older copies that start Archivist another way are updated too), Cursor (`~/.cursor/mcp.json`) and VS Code (`Code/User/mcp.json`, `servers`,
  `type: stdio`) as JSON; Codex (`~/.codex/config.toml`, `$CODEX_HOME`) with `toml_edit`,
  formatting kept. Every other entry and setting stays; the file as it was is kept as
  `<name>.before-archivist.<ext>`; a file that doesn't parse (VS Code allows comments) is
  left alone and the user is told. Claude Code rewrites `~/.claude.json` while it runs, so
  its command line does it (`claude mcp add --scope user`, found on the PATH or where its
  installers put it). The command and a JSON entry stay on the pane, folded, for any other
  client.
- **Reading** goes through `ReadOnlyLibrary`, so it works while the app has the library
  open. `read_item` gives the first pages' text of a PDF (the render helper) or EPUB, the
  pages of a comic, the pictures of a folder (at most 1280 px), and a PDF's first page as
  a picture when it has little text (a map). Reading file contents needs this computer's
  permission (`assistant-allowed.json` in the settings folder, by library id; Settings ›
  Assistant); without it the tools see titles, paths, types and tags only.
- **Answers** (`assistant::Answer`: type, tags per group, fields, a note) are checked
  against the library (its types and spellings, active tag groups, known fields, lengths)
  and queued as files in `.archivist/assistant/inbox/`; the library's one writer applies
  them (`Library::assistant_import`): the app every 3 s while the library is open and
  idle (event `assistant://imported`), else the next program that opens it
  (`archivist assistant-import`). An answer becomes signals of the source
  `provider:assistant` on the item's main file, so tags follow the tag rules (the user's
  own win; "Assistant" as their source) and feed suggestions when organizing is on. Its
  fields that aren't folder levels (title, volume, issue, year, author, ISBN) also go on
  the item right away (`items.title`, `items.fields`: the name, the Details panel's
  About, search, and file names when organizing); a value the user chose for an item
  they placed themselves stays, and accepting a suggestion later keeps the assistant's
  values. Folder-level fields (publisher, series, system…) are fields to the assistant
  too (§4.3): `get_item` shows the item's place as fields, and an answer sets those
  values at once (source `provider:assistant`); with every required level set the item
  is accepted. A place the user chose is not changed. The title, fields and place from
  before the first answer are kept (`assistant_before`, schema v10; `place` v11), so
  forgetting the answers restores them. One that
  cannot be applied moves to `inbox/failed/` with the reason. `library_info` gives the
  assistant the library's file-name template, so it writes clean titles.
- **The queue.** An item is pending until an answer for it was applied (`assistant_done`,
  by the content of its files, catalog v8) or is waiting in the inbox. `Library::
  assistant_reset` (Settings › Assistant › "Forget the assistant's answers") removes its
  tags as the user's removals and makes every item pending again.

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
     → record in the journal that this run published it → delete source.
   - Remove folders left empty, only within the library (never the inbox).
4. **Undo:** replay the journal in reverse with the same no-replace checks.
5. **Resume:** on open, any journal not marked complete is offered for resume or rollback.
   Recovery decides what happened by content, never by a path merely being free, and
   deletes a source only when the journal records that this run published its copy.
   A journal is trusted only for its own library, with every path inside it; one
   recorded on another computer is resumed only after the user confirms.

`filing.mode = "catalog-only"` skips steps 3–5 entirely: the hierarchy exists only in
the app (a "virtual view").

Windows specifics: use `\\?\` long paths internally; handle files locked by other
processes (retry, then skip with a clear error). Cloud placeholders are never read or
moved until downloaded: Windows Files On-Demand attributes, macOS dataless files
(`SF_DATALESS`) and old iCloud `.icloud` stubs. Placeholder items (§4.1) can be placed
in review by name, but Organize skips their files ("Online only. Make it available
offline to organize it.").

### Leftovers

**Subtitles left behind.** A subtitle that is still where its video was before an earlier
Organize run (by the journals) is moved to that video and named after it, as if it had moved
with it. It never blocks the video: a taken name gets a number (`Heat (1995).2.srt`), and an
identical file already there leaves it where it is.

**Folders left behind** (`leftovers.rs`). Organize itself removes only folders it emptied
completely. "Clean up folders…" (History, and after a run) offers the rest. Only folders a
journal says files were moved out of, their direct subfolders, and folders without any file are
looked at, and one can go only when *every* file under it is

- the operating system's (`Thumbs.db`), or a picture or detail file whose identical copy lies
  with an item and stays (compared by content when cleaning up): ticked; or
- a small file of a type downloads come with (`.txt`, `.url`, `.torrent`, …): shown by name,
  not ticked.

A video, a subtitle (even one with an identical copy elsewhere), an item's own file, an
online-only file, a link or anything unknown keeps its folder, which is only listed. The library
folders, the inbox, kept and ignored folders are never offered.

The user looks through all of it before anything goes: each file with its text or picture,
where the identical copy stays, and the notes grouped by content, so that one judged once ticks
every folder it is in. In a folder that stays, single files can be ticked, except an item's own
file, an online-only one or a link.

What was ticked goes to the system's Recycle Bin or Trash (`trash.rs`), never into nothing: where
Windows would delete instead (no bin on that drive, or too large for it), the file or folder stays
and is reported. Each one is compared with what was shown right before it goes. Windows takes up to
a second for each, so there is progress and a stop.

### 8.1 Implementation notes (M3)

Modules `schema` (templates, sanitizer), `plan`, `journal`, `filing` (apply, undo,
resume, rollback; `filing::fsops` for the platform file operations) in
`archivist-core`; `Library::{plan, apply, undo, last_undoable, pending_journals,
journal_resume, journal_rollback, history_list, save_config}`.

- **Templates.** `{field}`, `{field:02}`, `{field?}`, `{field:02?}`, `{ - field?}`
  (a prefix of punctuation and spaces, written only with a value; an empty prefixed
  field drops nothing else), `{{`/`}}`. Values:
  node names by level type id, then item fields (strings, numbers, arrays joined with
  `, `), then the item title for `title` and the product level. An empty optional field
  drops itself, the literal characters glued to it (`v` in ` v{volume?}`, the brackets
  of `({year?})`) and one adjacent separator run (preferably the one before it); a
  folder that renders empty disappears. A missing required field (a comic without a
  volume number, a novel placed under a comics series) sends a placed item into its
  place's folders keeping its original file name — `{level}/…/{file}`, levels the
  template marks optional stay optional — so it is never filed as `_Unsorted`. Only
  items without a place, or whose place lacks a level, use the fallback template
  (`PlanItem.fallback`). `{file}` is the path relative to the item's common folder
  (so TTRPG `Maps/` subfolders survive) or the file name for single-file items;
  `{original_path}` drops the fallback's own literal prefix so `_Unsorted/…` stays put.
- **Folders of images** (§6.5). A folder item moves as one folder named after the item,
  keeping its file names; its images are never given one target each (they would
  clash, or scatter into a level folder). The folder comes from where the template puts
  the main image: a template that names the file after the item
  (`{series}/{series} v{volume:02}.{ext}`) gives that name without the extension
  (`Image/Saga/Saga v01/`); one that keeps file names (`…/{file}`) gives the folder above
  the file when that folder is the item's own (`{product}`, `{title}`: TTRPG
  `…/{category}/{product}/`), else a folder titled after the item inside it
  (`{category}/Moebius Sketchbook/`, also for the place template `{level}/…/{file}`); the
  fallback's `{original_path}` keeps the folder where it is. Images in subfolders of the
  item keep their relative paths. Verification, the journal, collisions and undo are
  those of every other move.
  The books preset template is now `{author}/{series?}/{series_index?} - {title}.{ext}`.
- **Tag levels** (§4.2). `[schema] tag_levels = ["universe"]` marks levels that are tag
  groups: `levels = ["universe", "publisher", "series"]` files `{universe?}/{publisher}/
  {series}/…`. Places (analysis, review, the derived tree, `item_assign_path`; §4.3) use
  only the other levels (`Schema::node_levels()`; node types follow them), so adding or
  removing a tag level never changes an item's place or suggestion; only Organize
  moves its files. The folder is the item's primary tag of that group (§4.2); a tag
  level is always optional (the plan reads `{universe}` as `{universe?}`), so an item
  without one skips that folder instead of falling back. A tag level must be an
  existing tag group listed in `levels`, and at least one level must be a place
  (`save_config` refuses otherwise); a group used as a level cannot be removed.
  Limitations: one folder per item (the primary value; other values of the group stay
  tags only); `{decade}` is available in templates but Decade is not offered as a
  folder level in the app; changing the primary tag moves the files at the next
  Organize, like any change of place.
- **Sanitizer** (per component): NFC; control chars and zero-width/bidi formatting
  characters (U+200B–200F, U+202A–202E, U+2060–2064, U+2066–2069, U+061C, U+FEFF)
  removed; `:` → ` -`; `<>"/\|?*` →
  `_`; whitespace collapsed; leading dots/spaces removed (a leading dot would hide the
  file and the scanner skips dotfiles); trailing dots/spaces removed; Windows device
  names (`CON`, `NUL`, `COM0`–`9`, `LPT0`–`9`, also `COM¹²³`, with any extension) get a
  `_` after the base name; at most 200 bytes, cut on a char boundary keeping an
  extension of ≤ 16 bytes; never empty (`_`).
- **Plan.** Scope: all `accepted` and `filed` items (filed ones so a changed template
  re-files them; in-place files are `unchanged`), or given uids. Per blob one present
  location: one already at its target, else, for a single-file item, the first path;
  for a multi-file item, the shallowest copy inside the deepest folder that holds a
  copy of every file (so a stray duplicate elsewhere neither moves nor flattens the
  item's structure); other copies are `duplicates` (left in place). `{file}` is cut
  relative to that folder by whole path components, falling back to the file name
  (never by a length taken from another path). Pending (cloud) and missing files are `skipped` and the
  item is not `complete` (it is not marked filed); so are the never-read files of
  placeholder items (`plan::CLOUD_REASON`, "cloud file not downloaded yet"). Collisions compare paths
  case-insensitively after NFC (`schema::path_key`): two moves to one target, a target
  that stays occupied by an unchanged/duplicate file, or a target that exists on disk
  and is not moved away block the items involved (iterated to a fixed point); the rest
  proceeds. So does a target whose existing ancestor folder is a link or junction (the
  file would leave the library), a file, inside a nested library or matched by
  `[scan] ignore` (it would go missing), or whose absolute path is too long for the
  platform (macOS 1023 bytes, Linux 4095, Windows 32,000 UTF-16 units). Target folders are spelled as they already exist on disk (matched
  case-insensitively after NFC; else as an earlier move of the same plan spells them),
  so a template saying `Image/Saga` next to an existing `image/saga` files into
  `image/saga` and records that spelling in the catalog: planning again settles.
  `new_folders` lists folders to create. Moves are sorted by target; plans
  are deterministic apart from `id` (`YYYYMMDD-HHMMSS-<random>`) and `created`.
  `Plan::without_items` removes items the user excluded in the preview. The CLI
  preview (`archivist plan`) lists the duplicates left in place with the path of the
  copy that is filed (one content belongs to one item, §4).
- **Apply.** Steps are ordered so a move never targets a path another move still has
  to vacate; case-only renames and cycles go through a temporary name
  (`.archivist-<id>-<n>.tmp` in the source folder; a case-only rename's two halves are
  adjacent). The journal
  (`.archivist/journal/<id>.json`: entries `pending|done|failed|undone`, items with
  their previous status, removed folders, `seq` for ordering, and `library_id`,
  `machine_id`, `host` of the writer) is written via temp file
  + fsync + rename + directory fsync (and a parent fsync when `journal/` is created)
  before the first move, and flushed every 32 entries, before a move into a path that
  an unflushed move vacated (swaps, chains), around every cross-volume copy, and at the
  end. Per entry: the source must exist and match the catalog stat
  (else a rehash must equal the expected hash), the target must not exist; the rename
  is no-replace (`renamex_np(RENAME_EXCL)` on macOS, `MoveFileExW` without
  `MOVEFILE_REPLACE_EXISTING` on Windows (paths with a NUL refused), `link`+`unlink`
  elsewhere, the link removed again if the unlink fails). Filesystems without an atomic
  no-replace rename (exFAT, some shares) claim the target name with an exclusively
  created empty placeholder and rename over it. `EXDEV`/`ERROR_NOT_SAME_DEVICE` →
  record the partial copy `.archivist-part-<random>.tmp` (target folder) in the entry
  (`part`) and flush, copy into it (created exclusively; removed on failure only if this
  call created it), fsync, BLAKE3-verify, rename it into place, record `copied_to` and
  flush, then delete the source; if the source cannot be deleted, the copy is removed
  again and the entry fails ("nothing was moved"). Partial copies are dotfiles (never
  cataloged) and temporary names (scans report leftovers in `ScanReport.parked`).
  Windows sharing/lock
  violations are retried 3× (100/250/500 ms), then the entry fails with a plain message.
  The catalog row (path, stat, `disk_path`) and the item's search text are updated in
  the same step. A failed second half of a temp move puts the file back. Items whose
  entries all succeeded (and that were complete) become `filed`. Then folders left
  empty are removed (never the root, `.archivist/` or the configured inbox; `.DS_Store`,
  `Thumbs.db`, `desktop.ini`… do not keep a folder alive and are deleted with it, only
  when nothing else is in the folder, which is checked again before it is removed). Cancel stops after the current move, but never while any file
  sits at a temporary name (the set of parked files is tracked from the journal: a
  park done, its unpark not); the journal stays `applying`. **No file is ever left at a
  temporary name in a finished journal:** at the end of every apply, undo, resume or
  rollback each parked file is moved on to its target or back to its source (whichever
  is free, preferring the run's direction); if both are taken, the journal stays
  pending (`applying`/`undoing`) and the file is reported. Scans list stray
  `.archivist-*.tmp` files in `ScanReport.parked` (they are dotfiles, never cataloged).
  While any journal is pending, apply, undo of another plan, scans and
  `Library::item_assign_path` fail with `Error::OrganizePending { id }`; the app offers
  resume or rollback first. A journal file that cannot be used (unreadable or
  unparseable, a newer format, or a path that is not a plain relative path inside the
  library) blocks the same way with
  `Error::InvalidJournal` naming the file, and is listed by `pending_journals()` with
  that message as its summary; the user moves it away. A readable journal under a
  different file name (a sync client's conflict copy) is ignored and listed by
  `Library::stray_journals()`. Long paths use `\\?\` / `\\?\UNC\` for the Win32 calls.
  Journal and catalog paths go through `fsops::try_abs_path`, which refuses empty
  parts, `.`/`..`, absolute, drive or UNC parts, `\` and `:` on Windows, NUL and any
  `.archivist` part; `fsops::abs_path` returns an unusable path (with a NUL) for those.
- **Undo** reverses `done` entries newest first with the same checks; items whose
  files this undo moved back, or that this plan filed and no newer applied plan filed
  again, get their previous status back (others are left alone). When a step fails, files
  the undo already parked under a temporary name go back on to where the plan put them
  (the mirror of the apply side), so that part stays applied and the undo can be
  retried. If some entry cannot be
  reversed (its original path is taken, the file changed), the journal stays `complete`
  so undo can be retried; otherwise it becomes `undone`.
- **Resume / rollback.** `Library::open` logs pending journals; `pending_journals()`
  lists them. Only a journal of this library (`library_id`) written or adopted on this
  computer (`machine_id`) is run; otherwise `Error::JournalForeign { id, host }` asks
  for confirmation, then `Library::journal_adopt(id)` takes it over (the CLI asks on the
  terminal). Both first *reconcile* by content, because a swap or a chain reuses source
  paths: the interrupted run's moves (an apply's pending entries in order, an undo's
  done entries reversed) are walked backwards; a move happened if the next move of the
  same file (the next one leaving its destination) happened, or else if its
  destination holds the entry's hash under exactly its name (compared after NFC,
  case-sensitively) and its source does not hold it, or the entry records that this run
  published a verified copy there (`copied_to`; the source is then deleted). Recorded
  moves are applied to the catalog in their original order. Partial copies recorded in
  `part` are removed. A destination that already holds the content without a
  `copied_to` record (a sync client, a second download) is never adopted: the entry
  fails and both files stay. `journal_resume` finishes the interrupted operation;
  `journal_rollback` reverses it (an interrupted undo is rolled back by re-applying).
  Crash-injection tests (`filing::tests`, `cfg(test)` hooks aborting right after the
  N-th rename, after a catalog commit, after a partial or a published cross-volume copy
  and inside `finish`; a hook forcing the cross-volume path) interrupt swaps and chains
  after every rename, also with the journal's progress lost, and check names, contents,
  undo and catalog consistency.
- **Acceptance rule: recovery keeps only what the app can prove** (review D6.1). A source
  is deleted only on evidence that this run put the same content at the destination:
  the next move of the same file happened, or the destination holds the entry's hash
  under exactly its name while the source does not, or the journal records a verified
  copy this run published (`copied_to`). For every step of a swap, a chain and a
  cross-volume move (before and after each rename, copy, verify, publish, delete and
  catalog commit) the crash tests say which state Undo continues from and check it. A
  file with the same content that the run did not create is a separate location: it is
  never adopted, and both files stay.
- **History:** `history_list()` (or `journal::history_at(root)`, which needs no open
  library and no lock, for an app that wants the history without the library mutex)
  reads the journals: id, created, finished, state,
  moved/failed counts, undone flag and a summary ("Moved 132 files into 14 folders",
  "Filed 12 items (catalog only)").
- **Catalog-only mode** renders the same plan (for the virtual view) but the journal
  has no entries: apply only marks items filed, undo restores their status.
- **Config.** `[filing]` (`mode`, `inbox`) and `[backups]` (`keep`), with serde
  defaults for missing keys; `format = 1` is the `library.toml` format number (a newer
  one is refused). `Library::save_config` validates templates and globs, keeps id/format, merges
  the values into the existing TOML with `toml_edit` (unchanged values keep their
  formatting; comments and unknown tables such as `[providers]` survive), writes
  atomically and re-syncs node types. When the existing file cannot be read or parsed
  (a half-finished hand edit) it returns an error and writes nothing (review C32).
- **Browser queries (for the app).** `items_query` returns per-row file count, size,
  `added`, `has_duplicates`, `has_missing`, the breadcrumb (assigned path, else the
  suggested one, `path_suggested`), fields and suggestion confidence, computed set-wise
  in one statement plus one query for all breadcrumbs of the page (the place values in
  level order, §4.3). Filter:
  `list` = `all | inbox (inbox+proposed) | unsorted (no place) | duplicates | missing`,
  combined with `text`, `status` and `place` (items with every one of those values; a
  tag id works too). Sorts: `title`
  (natural key in `items.sort_title`: case/accents folded, numbers zero-padded to 10
  digits), `added` (newest first), `size` (largest first); all keyset-paginated with
  `ItemCursor { key, id }`; `items_count(filter)`. `item_get` adds signals, free tags
  and the suggestion with reasons; `location_get(path)`. The FTS table gained a
  `title_alt` column with squashed punctuated words (`X-Men` → `xmen`). The catalog also
  has `items.sort_title`, `locations.disk_path`, `item_redirects` (uids of items joined
  into others resolve to the survivor) and a partial unique index on top-level node
  names.
  `Catalog::open_readonly` opens a query connection without migrations (also behind
  `ReadOnlyLibrary`, §3); catalogs on UNC paths use the rollback journal instead of WAL
  (`Library::location_warning`, `ReadOnlyLibrary::location_warning`).
- **Unsafe code:** the workspace lint is `deny` (was `forbid`) so the two FFI calls in
  `filing/fsops.rs` can be allowed locally.

## 9. UI (React + TypeScript)

Stack: Vite, React, TanStack Query (over Tauri commands), TanStack Virtual (large
grids/lists), Radix primitives + a small design system, Zustand for UI state.

Screens:

1. **Welcome:** create library (pick folder → pick preset → name), open recent.
2. **Library:** left sidebar = ontology tree (by level) + free tags + smart lists
   (Inbox, Unsorted, Duplicates, Missing); main = virtualized cover grid / table toggle;
   right = item inspector (fields, files, signals "why", reading status). The library
   name at the top of the sidebar is the **library switcher**: the recent libraries (this
   one ticked, unreachable ones greyed out "Not connected"), then Open Library… and New
   Library…. Rescanning is the toolbar's refresh button; Library Settings, Close and
   Delete are in the File menu (and Settings in the sidebar footer). The inspector
   collapses to a thin strip on the right with an expand button at its top (Ctrl/Cmd+I or
   View › Show or Hide Inspector toggles it; remembered per view mode); the toolbar has
   no toggle for it. Right-clicking an item in the grid or the list offers **Open** and
   **Show in folder** (the item's preferred file, else its main or any file on disk,
   selected in Explorer or Finder); an "Inside books" hit offers **Open at this page** and
   **Show in folder** for the exact file that matched. Every file row in Details shows the
   file’s full path from the library folder (wrapping, selectable, with a copy button)
   and the same Open and Show in folder buttons.
   Where files stay where they are (§6), the toolbar has no Organize button or review nudge,
   lists no status, and the sidebar offers "Move them into folders…" (Settings › General).
   **Look-ups for filed items.** All items (and Shows) offers
   "Ask TMDB…" for the whole library, after a confirmation that names the count and any
   model that may charge for it; selected items and a single item in Details can be asked
   about too. Filed items get tags, details and a missing cover, but keep their place:
   only undecided items get suggestions (§5).
   **Missing files.** An item whose file is gone from disk shows "Not in the library
   folder any more" in Details with **Remove from library…**; its right-click menu has the
   same entry, and the Missing list has **Remove all…**. After a confirmation, the core
   forgets the missing files and deletes the items left without one, with their reading
   progress and tags (`Library::forget_missing`, design §4.1). Nothing on disk changes; a
   file that comes back is found by the next scan as a new item.
3. **Analyze:** progress, then ontology review and item review (§6.4).
4. **Plan:** before/after tree diff, errors, apply, with progress and cancel.
5. **History:** applied plans with undo.
6. **Settings:** General (name, kind, folder, filing mode, and at the bottom "Delete
   library", §3), schema editor with live template preview, ignore rules, backups, and
   Look-ups (tag providers: allow on this computer, keys, add an AI model or Open
   Library, ask automatically after scans). The provider editor is no longer hidden
   (review S8 was settled by hiding it until M7; it is real now). When a library defines
   look-ups this computer has not set up, the library grid shows a compact one-line
   note ("Online look-ups (Metron and ComicVine) can help name your files. Set up…"),
   dismissed per library. It never shows during a scan or on Review, and only when no
   other bar (scan progress, scan notice, look-up result, review nudge) is showing:
   one bar at a time.

Tags in the UI (§4.2; the word "facet" never appears): the Details panel's **About**
section lists the details (fields: release year, series start year, pages, issue…;
folder levels and tag groups left out) and then each tag group that has tags, under its
label, as chips; hovering a chip says where it came from ("Read from the comic's
details", "From the file name", "From ComicVine", "Added by you"; look-up chips are
tinted). A chip filters the list, its × removes the tag (for good), "+ Add" offers
type-ahead over the group's values and creates a new one on Enter, "Add tags…" picks a
group without tags first. The sidebar's **Browse by** lists the groups with values for
the current list (collapsible, top 5 with counts, "Show all"); a value toggles a filter
(OR within a group, AND across), shown as removable chips under the toolbar and
cleared when the view changes. **Settings › Tags** lists the groups with counts: add,
rename, remove (with a confirmation naming how many items lose tags), and per group its
values with rename and "Merge into…"; Decade is read-only. **Settings › Folder
structure** offers "Use tags as a folder…", which adds a group as an optional folder
level; **Settings › Look-ups** offers "Remove all tags from ComicVine (N)…".

UI notes (usability pass): when the window is wide enough for the Details panel to sit
beside the items (≥ 1100 px), it is always there, showing "Nothing selected" when
nothing is, so selecting never makes the grid's covers jump or the list's columns
resize; in narrower windows it floats over the content and comes only with a
selection. Its toggle (Ctrl/⌘ I) is remembered per view mode (grid, list). The toolbar title keeps at least ~100 px and
the item count and search box give way first (container queries on the content
column). Sheets and the place picker are modal over a full-window dimmed, blurred
backdrop and fit the window with 24 px margins. Placing an item says "Placed in
Image › Black Cloak" with Undo (`item_unplace`); the review queue then shows next an
item that now has the same suggested place. Organize's preview heading counts only the
ticked files and their folders.

**Acceptance rule: test the desktop entry point at library scale** (review D6.4). The
Tauri commands the main screen calls (first page, next page under another sort, the
missing list, sidebar counts) are tested through the IPC layer on a library of
thousands of items against a time budget (`a_large_library_answers_quickly` in
`app/src-tauri/tests/ipc.rs`: 4,000 items, 1.5 s per call in a debug build; search inside
books, with part of the files indexed by the fake PDF helper, 2.5 s). Queries
run outside the app's state lock, so a slow one never blocks cancel or writes.
`scan_cancel` does not take the state lock at all: the open library's session and its
current scan's cancel flag sit behind a small lock of their own (`AppState::cancel_scan`),
so Cancel answers at once even while a command holds the state. The scan banner says
"Stopping the scan…" and disables its button (Cancelling…) the moment Cancel is pressed;
the scan's `cancelled` event (with `newItems`: the items its committed batches made) then
ends it with a "Scan stopped" toast, and the lists show what was found. A cancelled scan
starts no covers, look-ups or indexing pass; the next scan catches up. A command
that lists or counts gets a case there.

**File types.** Each item shows what its files are (module `format`): a calm upper-case
badge on the cover in the grid, bottom left (10 px, white on a 36 % black chip, above the
reading bar; the volume badge stays bottom right, the online-only cloud top left), a
**Type** column in the list (after Location), "File type" in Details › About, and each
file's type in its line under Files. The type is the sniffed media type's (PDF, CBZ, CBR,
CB7, EPUB, ZIP, RAR, 7Z, MOBI, AZW3, JPG, PNG, GIF, WEBP, TIFF…), i.e. what the file
really is: a `.cbr` that is a ZIP shows **CBZ**, with a dotted underline and the tooltip
"Named .cbr, actually a ZIP comic" (Details: "CBZ (named .cbr)"). Matching names need no
note, so for almost every file the badge simply repeats the extension the user knows.
Content that was not recognised, and online-only files never read, use the extension. An
item lists the types of its main and alternative-format files, the preferred one first,
each once ("CBZ · PDF"; the grid and list show two, then "+1"); extras and supplements
(maps, handouts) are left out unless there is nothing else. **Browse by › File type** is
derived like Decade (`f:PDF` filter keys; SQL function `archivist_format(media_type, path)`
registered on every catalog connection, the same Rust rule): shown only when the current
list has two types or more (or one is chosen), not in Settings › Tags, never a folder level.

**Search inside books** (indexing design §2.2). The search box has a scope switch,
**Titles | Inside books** (remembered). Titles filters the list as you type, as before.
Inside books searches on Enter, within the view and tag filters on screen, and shows
pages grouped by book instead of the grid: the title, the place ("D&D › 5e › Core
Rules"), and per page "p. 195" (the printed page number) or "page 197", "3 matches", the
heading, and the snippet with the matched words in bold; the file name when one book
matched in several files, "online-only", and "also in N other places" for duplicates. A
reading-status menu narrows it further. "More in this book" lists that book's other
matching pages in place. Notes say "Searched for “grapple” instead of “grappel”." and
"Still reading the text of your books (240 of 312 files). Some pages can’t be found yet."
When search inside files is off the screen says so with **Open Settings** (the
`search` section). Down in the search box moves into the results, Up / Down / Home / End
move between hits, Enter opens one in the reader at that file and page. The list and the
"Browse by" counts are not filtered by the typed words while Inside books is on.

Platform polish: one instance per user (`tauri-plugin-single-instance`: launching Archivist again unminimizes and focuses the open window and exits), native menus and shortcuts, drag files in from Finder/Explorer,
"Reveal in Finder/Explorer", open in default app, Quick Look (macOS) on space.

**Videos** play in the user's own player: Details offers "Play" instead of "Read", and
double-click or Enter does the same. Archivist can't see how far they were watched, so
Not watched / Watching / Watched is set by hand. Movie and TV libraries leave out what
only makes sense for reading: "Recent" and "Inside books". A movie library lists no
folder tree, since each movie is its own folder.

### 9.1 Reader

Comics (CBZ / CBR / CB7 and other ZIP / RAR / 7z archives of images), single pictures,
folders of images (§6.5), PDFs and EPUBs open in the app. Everything else still opens in
its own app.

**Tabs and Recent.** Every document opens in a tab (`state/reader.ts`, `ReaderTabs`): a
strip at the top of the window lists **Library** (Home) and the open documents. The
reader stays full-window below it; Home shows the library as it was, with every tab still
open where it was (its book stays open, only the tab shown takes the keyboard). Opening an
item that has a tab shows that tab; a search hit gets a tab of its own. At most 6 tabs
(the oldest closes; the backend keeps 8 books, 6 PDFs, open). Esc goes Home, the tab's
close button or Ctrl+W closes it (File › Close Library's Ctrl+W closes the tab while one
shows), Ctrl+Tab / Ctrl+Shift+Tab move between tabs. A library's open tabs are kept on this computer (local storage, by library
folder) and come back when it opens again, on Home; each restored tab opens its book
when first shown. **Recent** (below All items in the
sidebar, list `recent`) lists the items read most recently, newest first, by when the
reader last saved a position (`Catalog::recent_items`, up to 100; a title search narrows
it); File › Open Recent Document lists the first 10 (`menu_set_recent_documents`, kept in
step by the webview; choosing one emits `menu://open-document` with its uid).

**UI.** **Read** (or **Continue reading** with "42% read") in the Details panel, and
double-click or Enter on a cover, open a full-window reader *over* the library: the grid
underneath is never unmounted, so Esc returns to exactly the same scroll position,
selection and focus. The controls (title, "12 / 180", view options and close at the top;
previous / next, a page scrubber and a page strip at the bottom) come with the mouse and
fade after ~2.6 s at rest, and stay while the pointer or keyboard focus is on them or a
panel is open; the cursor hides with them. Online-only items show "This item is online
only · Make it available offline to read it" (the Details button is disabled with the
same words); anything that can't be opened gets one calm sentence and "Back to the
library". Light and dark follow the app.

- **Comics, pictures and PDFs** (`PagedReader`): *One page*, *Two pages* (the cover
  alone, then 1–2, 3–4…; a landscape page — a double-page scan — stands alone and pairing
  starts again after it; a last page without a partner is alone) or *Scroll down* (one
  continuous strip, for webtoons and long PDFs); *Fit page* or *Fit width*; zoom
  100–400 % (+ / −, Ctrl/⌘ + wheel or + / − / 0, buttons) with drag to pan; *Right to left
  (manga)* for comics, kept per series in the catalog. Arrow keys follow the reading
  direction, PageUp / PageDown / Space (Shift+Space back) / Home / End, clicks on the left
  and right thirds turn pages (the middle shows or hides the controls), the wheel turns
  the page once the page itself can't scroll further. Layout and fit are remembered per
  kind on this computer (comics default to one page fitted, PDFs to the strip fitted to
  the width). PDF pages are asked for at the width they are shown × the device pixel
  ratio, rounded up to 128 px steps (so sizes share the cache), at most 4096; the next
  two views and the previous one are fetched ahead. A page that can't be loaded is
  asked for once more by itself; if that fails too it shows "This page couldn't be
  shown", the reason, **Try again** and, for a PDF, **Open in your PDF app**, and turning
  back to it later tries afresh. A retry (`retry=<n>`) also lets a PDF page the helper
  crashed on start a helper once more (`PdfBook::allow_retry`). Pages that failed, and
  retries that worked, are logged on this computer (`logs/reader.log` in the local
  Archivist folder, at most 1 MB plus the file before it). The navigation
  rules are pure functions (`app/src/screens/reader/nav.ts`, unit tested).
- **EPUB** (`EpubReader`): foliate-js 1.0.1 (MIT, `crates/archivist-core/THIRD-PARTY.md`)
  paginates the book (two columns on wide windows, at most 720 px a column), with text
  size 80–200 %, page colour *Like the app* / Light / Sepia / Dark, a contents panel, a
  position scrubber and "Chapter · 34%". Keys, clicks and the wheel inside the book's
  frames are forwarded to the same navigation.

**Reading status and progress.** `items.reading` is `unmarked` ("Not started"),
`reading` or `read`, and Details has a three-way control for it. The reader moves it
forwards only: opening an unmarked item makes it *Reading*; showing the last page (in a
spread: the view with the last page; in the strip: the bottom; an EPUB: the end) makes
it *Read*; nothing automatic ever takes *Read* back. Where the reader is goes to the
catalog (`reading_progress`, v5): the first page shown as text (or the EPUB CFI), page,
page count and a 0..1 fraction, sent at most every 0.7 s and once more on close. Covers
in the grid and list carry a thin bar (blue while reading, green when read; hidden when
"Not started"), patched into the cached lists without a refetch. Joining items keeps the
target's progress, else takes the source's. While a scan, Organize or look-up holds the
library, these changes wait in memory (`OpenLibrary::reading_write`) and are written
when it is free, at the latest when the library closes; the command answers with the
status it will have.

**Serving pages.** The webview gets no file access for the reader either. `reader_open`
chooses the file (preferred readable, else main, else any), opens it in Rust and returns
a **token**: 128 random bits. Pages are then plain `<img>` URLs on the custom
**`archivist-page`** scheme (`register_asynchronous_uri_scheme_protocol`, answered on
their own thread): `archivist-page://localhost/<token>/<n>` (Windows:
`http://archivist-page.localhost/…`, the `/` percent-encoded by `convertFileSrc`),
`?w=<px>` for PDFs; an EPUB is never sent whole: `<token>/entries` lists its files (JSON,
`[{name, size}]`) and `<token>/entry?n=<name>` is one of them (at most
`MAX_EPUB_ENTRY_BYTES`, 64 MB, read within the shared byte budget). A request reaches only the book its
token names; tokens die on `reader_close`, when newer books push old ones out (at most 8
open books, of them 6 PDFs: one per reader tab) and when the library closes. Only `GET`, only the main
window; responses carry `nosniff`, `default-src 'none'; sandbox` and `private,
max-age=3600` (a token's pages never change). If the file moved meanwhile (Organize), the
book is found again by its hash and read from there.

**Comic pages** (`archivist_core::reader::ComicBook`): the archive's images in natural
order without `__MACOSX/` and hidden entries (the cover rules, minus the `cover*`
preference), up to 20 000 pages; each page read when asked, through the same limits as
covers (64 MB per entry, directory limits, encrypted entries refused) and within a
process-wide 256 MB byte budget (shared with extraction and thumbnails, §6.5) for what is
being read at once; RAR and 7z pages come from the archive helper (§6.5). Pages are kept in a 96 MB LRU
per book. A **solid** RAR or 7z can only reach a page by decompressing what comes before
it, so a miss there decodes a *run* — that page and up to 15 more, at most 48 MB — in one
pass (`extract::archive::read_run`, still capped at 256 MB skipped) and keeps them:
paging forward re-reads the archive once per run, not once per page.

**Folders of images** (`ComicBook::files`): an item that is a folder of images (§4,
"Roles") opens as a comic (`kind` `comic`: two-page view, right to left, the same keys)
whose pages are its images in natural order of their file names, up to 20 000. Only
images whose file is here are pages (one present location each); online-only and
missing ones are left out, and an item with none here says "Make it available offline
to read it". A page is read when asked for with the comic limits (64 MB per image, the
byte budget, the 96 MB page cache), through `cloud::open_local`, so a file the cloud
client made online-only since the last scan fails with that sentence instead of being
downloaded (`cloud::is_not_local`). After Organize moved the files, each page is found
again by its hash. Reading progress is the item's, as for every book.

**PDF pages** (`reader::PdfBook`): one long-lived `archivist-render --serve` helper per
open PDF (protocol 6, `crates/archivist-render/src/serve.rs`): it loads PDFium and the
document once and answers line-delimited JSON on stdin — `{"op":"render","page":i,
"width":w}` → a header line `{"ok":true,"width":W,"height":H,"len":L}` and `L` bytes of
JPEG (quality 88) on stdout; `{"op":"find","page":i,"terms":[…]}` (protocol 5) → the
terms' places on that page by PDFium's own text search (`FPDFText_FindStart` /
`FindNext`, case-insensitive, whole words when a term is made of words, anywhere as a
fallback for a term of four or more characters):
`{"ok":true,"page":i,"matches":[{"term":k,"rects":[[l,t,r,b],…]}],"truncated":false}`,
matches in reading order, rectangles as fractions of the page as drawn (corners mapped
with `FPDF_PageToDevice` on the render's own configuration, so rotation and crop box are
applied). At most 16 terms of 100 characters (more is a bad request; `PdfBook::find`
cleans and caps them first), 256 matches, 16 rectangles a match and 3 s of searching a
page (then `truncated`), under the same per-request watchdog and crash handling as a
page; `{"op":"outline"}` (protocol 6) → `{"ok":true,"outline":[{"title":…,"depth":d,
"page":p},…],"truncated":false}`, the bookmarks as `--text` reads them, at most 5,000
entries and 150,000 title characters (`PdfBook::outline` asks once and keeps the
answer; the reader's **Contents** panel for PDFs, through `reader_outline(token)`,
nested by depth, the entry of the page on screen marked; no button without bookmarks,
or with an older helper); `{"op":"count"}`; `{"op":"quit"}` / end of stdin.

Out-of-range pages and bad requests get `{"ok":false,"error":…}` and the helper carries
on. Before it starts: the render cap (4 GiB, §3 "Rendering"; no PDF is parsed in the app, §6.5);
over it, `ReaderError::TooLarge` and "This PDF is too large to show here. Open it in your
PDF app." with **Open in your PDF app** (the reader's open errors that name the PDF app —
this one and "no renderer" — offer that button, opening the item's preferred PDF). At start
a hello line with the page count and page sizes, or the one-shot exit codes (password,
unreadable, too large, no PDFium). Large scans are fine within the 15 s per page: measured
on Windows (release helper, PDFium chromium/8125, file in the OS cache) with a 1 GB PDF of
89 A4 pages at 600 dpi (one 11 MB JPEG each): open 30–90 ms, a page at 1280 px 160 ms, at
2560 px 370 ms, at 4096 px 430 ms, the 512 px cover 140 ms; opening it with a damaged
cross-reference table (PDFium rebuilds it by reading the file) 0.3 s; one A4 page at
1200 dpi (45 MB JPEG) 0.6 s at 1280 px and 0.9 s at 4096 px
(`timing_a_1_gb_scanned_pdf` in `crates/archivist-render/tests/pdfium.rs`, `--ignored`). A
cold read adds the disk's time for the bytes a page needs (a page's own image, not the
file), so the limit stays 15 s, also for the first page. The helper is started with
`--timeout` 60 s (4 × 15 s) for its own watchdog, which also covers opening the document
(before the hello line), and leaves after `--idle` (300 s) without a request; this side
waits 15 s + 2 s for a page (60 s + 2 s for a page that timed out before), caps answers
at 64 MB and lines at 1 MB, reads at most one answer ahead, checks that an answer is for
the page asked, and kills the helper's process tree (Job Object / process group, so the
helper also dies with the app). A crash or an answer that breaks the protocol (or names
another page) fails *that* page (`Crashed`, never tried again) and the next page starts
a fresh helper, at most 3 times per document. A page that runs out of time is not a
crash: it fails with a timed-out I/O error ("try again"), the helper is restarted, and
the page is drawn on the next request with the longer limit; timeouts never disable
the document. An idle exit restarts quietly.
Drawn pages are kept in a 64 MB LRU per (page, width).

**Opening a search hit or a citation** (indexing design §6.4). `reader_open_content(hash,
at)` opens a present file *of that content* — a hit in a map supplement opens the
supplement, not the item's preferred file as `reader_open` does — through the same choice
of location (`reader::pick`), checks, token and errors, and it checks the library session
(S13). `at` is a physical page index (PDF, comic) or, for an EPUB, a spine index and a
character offset into that spine document's text content (text nodes under `<body>` in
document order, script and style left out: what foliate's search walks). A hash with no
file here follows `blobs.supersedes` forward (`Catalog::newer_versions`, newest first, at
most 64) to the newest version that is here and opens the same page index (clamped); the
reader then says "Opened the newer version of this file; the page may have moved."
Online-only content answers `online-only` and the reader offers the usual download
confirmation (never a silent download); otherwise "That file is missing…". The reader
then finds the hit's words again **in that page's own text**: a PDF page with the
helper's `find` (`reader_find`), drawn as marks placed in fractions of the page so they
follow zoom and layout; an EPUB section with foliate's search matcher over the rendered
section, drawn with its overlayer, the first match at or after the hit's offset being the
current one (they are found again whenever the section's document is loaded anew); a
fixed-layout EPUB page, which has no overlayer, gets its matches painted with CSS Custom
Highlights inside the page's frame where the engine has them (else the snippet shows).
Up / Down (and Enter / Shift+Enter) step between the matches on that page,
Left / Right still turn pages, and a small bar says "2 of 5". When nothing is found
(normalisation differences, a comic) the page still opens and the bar shows the hit's
snippet. A hit from "Inside books" also fetches the file's other matching pages (the
same search, that book only): Up / Down go on past the page's last match to the next
matching page and back to the previous one's last match, and the bar says "Page 2 of 6
with matches" with buttons to move between them. In an EPUB the moves go between the
chapters (spine documents) with matches, since a chapter's marks cover all of its
matching sections: "Chapter 2 of 4 with matches". The pure helpers are in
`app/src/screens/reader/find.ts`; development builds also offer `archivist.sampleHits()` /
`archivist.openHit()` in the console (`app/src/dev/hits.ts`).

**Opening a hit is a look-up, not reading** (decided by the owner, indexing design §6.4).
A book opened by `reader_open_content` is marked `lookup`: opening it does not mark an
unmarked item "Reading", and `reader_progress` for it saves no position and no status
(reaching its last page does not mark it read); the reader sends none. Only opening the
book normally (from the library or Details) records reading.

**EPUB sandboxing.** The EPUB's files are fetched one at a time through its token, as
foliate-js asks for them (its `EPUB` class over our loader, `api/epub.ts`; the app unzips
each entry, so no book is ever held whole and EPUBs have no size limit); its chapters render in iframes from
`blob:` URLs, which inherit the app's CSP. Four locks: (1) the CSP allows scripts only
from the app (`script-src 'self'`, no `blob:`, no inline), so book scripts never run;
(2) the page frames have no `allow-scripts` where the engine allows it (Chromium, i.e.
WebView2 on Windows; foliate's sandbox is patched at build time in `vite.config.ts`).
WebKit (macOS) only delivers the app's events to frames that may run scripts (WebKit bug
218086), so there the frames keep it and the other locks hold; (3) every resource goes
through foliate's `transformTarget` `data` hook, whatever type it declares: the type is
normalised (lower case, no parameters), and anything a browser would show as a document
(HTML, XHTML, SVG, any XML), as text or as a Blob, is rebuilt from an allow-list of
elements and attributes and always served as XML, so it is read exactly as it was
cleaned (no `<noscript>` or raw-text surprises). Scripts, frames, `<object>`/`<embed>`,
forms, `<base>`, `meta refresh`, `on*`, `target`, `xml:base`, XSLT, link-setting SVG
animation and every URL that leaves the book (`https:`, `//`, `javascript:`, `file:`,
non-image `data:`, as the browser normalises them) are removed, also from stylesheets,
`<style>` and `style=` (`url()`, `@import`, `image-set()`, CSS escapes). Types that
aren't known are handed over as plain text (`app/src/screens/reader/sanitize.ts`,
tested) — this also covers `npm run dev`, where the CSP is not applied; (4) nothing in the
CSP allows a remote host (`connect-src`, `img-src`, `font-src` and `style-src` name
only the app, IPC, the page and cover schemes, `data:` and `blob:`), and links out of the
book (`external-link`) are cancelled instead of opening a window. Styles in the book stay.
The CFI of the current location is the stored position. foliate-js needs a few built-ins
older Safari lacks (`Object.groupBy`, `Map.groupBy`, `Array.prototype.at`,
`findLast(Index)`): `app/src/lib/polyfills.ts` adds them, and its one lookbehind regular
expression is rewritten at build time, so EPUBs open on macOS 11.

**Mock.** `npm run dev` without Tauri reads demo books: generated comic pages (24, SVG),
pre-drawn PDF text pages (14) and a three-chapter EPUB built in memory (one chapter
carries a script that must not run). `?demo=pagecrash` makes page 3 of a PDF fail,
`?demo=norender` pretends there is no PDF renderer, `?demo=bigpdf` that a PDF is over the
renderer's cap, `?demo=slowbook` slows opening.

**Checking the real app.** Debug builds only: `ARCHIVIST_READER_SMOKE=<folder>` (with
`ARCHIVIST_PDFIUM` and `ARCHIVIST_RENDER_HELPER`) opens or creates that library at
start-up, opens every readable item and lets the webview itself load pages through the
scheme as `<img>` and `fetch`; results are printed as `[reader smoke] …`
(`app/src-tauri/src/smoke.rs`).

**Not yet.** In a solid RAR / 7z, pages after the first 256 MB of the archive cannot be
shown, and each run of pages decodes the archive from its start again (one helper
process per run). No bookmarks or highlights of the user's own, no fixed-layout tuning

for comics made as EPUB, no reading of PDFs without the renderer (they open in the
PDF app), no per-book zoom memory, and no touch gestures beyond the mouse equivalents.

## 10. Distribution

- **Bundles** (`app/src-tauri/tauri.conf.json`): identifier `cc.bitnook.archivist`,
  `.dmg` with one universal binary (macOS 11+), NSIS installer (per-user, no admin) and
  `.msi` (per-machine) for Windows. Signing is optional: macOS signing + notarization via
  secrets; Windows signing not set up yet.
- **PDF page renderer** (§3 "Rendering"). PDFium is the prebuilt
  `bblanchon/pdfium-binaries` release **chromium/8125** (PDFium 158.0.8125.0; it matches
  `pdfium-render`'s `pdfium_8125` API), pinned by SHA-256 in `scripts/fetch-pdfium.sh`,
  which downloads `pdfium-<target>.tgz`, checks the hash and puts the library, its
  `LICENSE` and `licenses/` in `app/src-tauri/resources/pdfium/` (gitignored; never
  committed). macOS universal uses upstream's `mac-univ` archive (arm64 + x86_64 in one
  dylib, what `lipo` would make). `scripts/build-render-helper.sh [<triple> |
  universal-apple-darwin]` builds `archivist-render` (release) into
  `app/src-tauri/binaries/archivist-render-<triple>[.exe]` (universal: both Apple
  targets joined with `lipo`), the name Tauri wants for `bundle.externalBin`. Both go
  into the bundle only through `--config src-tauri/tauri.render.windows.json` /
  `tauri.render.macos.json` on `tauri build`, so plain `cargo build` / `cargo test` and
  `tauri dev` need neither file. Windows: the helper next to `Archivist.exe`, PDFium
  and its licences as resources in `pdfium\`. macOS: the helper in `Contents/MacOS`,
  `libpdfium.dylib` in `Contents/Frameworks` (`bundle.macOS.frameworks`, so it is
  signed and notarized with the app), the licences in `Contents/Resources/pdfium/`. At
  start-up the app takes `ARCHIVIST_RENDER_HELPER` + `ARCHIVIST_PDFIUM` if both exist,
  else `archivist-render[.exe]` beside its executable and the library in
  `resource_dir()/pdfium/`, `../Frameworks/` or (debug builds) the fetch script's
  folder; `tauri dev` therefore uses `target/debug/archivist-render` once the workspace
  is built and PDFium fetched. Missing pieces only turn rendering off. Updating
  PDFium: a newer chromium/NNNN with a matching `pdfium_NNNN` feature, new hashes, and
  a `THUMB_VERSION` bump. Size on Windows: NSIS installer 6.6 → 9.6 MiB, MSI 9.2 →
  13.1 MiB (PDFium 7.6 MB and the helper 1 MB uncompressed).
- **Version**: `app/package.json` is the app version (`tauri.conf.json` points at it);
  the workspace `Cargo.toml` version must match. The release workflow checks both against
  the tag.
- **Release**: `.github/workflows/release.yml` on tags `v*`, matrix `macos-latest`
  (`--target universal-apple-darwin`) + `windows-latest`, `tauri-apps/tauri-action`,
  draft GitHub release with the installers and `latest.json`. How to cut one and which
  secrets exist: `docs/RELEASING.md`.
- **Auto-update**: Tauri updater plugin against
  `releases/latest/download/latest.json`. The public key is injected by the release
  workflow (`TAURI_UPDATER_PUBKEY`); the repository config has none, and without it the
  plugin is not registered (dev builds never check). The app checks quietly at most once a
  day, downloads in the background, and offers "Update ready · Restart to update" in the
  sidebar (and Settings › Check for updates); never a blocking dialog, and not while files
  are being organized. Windows installs through NSIS in passive mode.
- **Webview security**: CSP `default-src 'self'; script-src 'self'`, `connect-src` IPC
  and the reader's page scheme, images from `'self'`, the page and cover schemes,
  `data:` and `blob:`, styles `'self' 'unsafe-inline' blob:`, fonts `'self'
  data: blob:`, frames only `blob:` (the EPUB renderer), no workers, no objects, no
  forms; no remote host anywhere. There is no asset protocol: cover thumbnails come on
  the `archivist-thumb` scheme, only from the open library's `.archivist/thumbs` folder,
  only as images (`nosniff`, a sandbox CSP), and the pages of a book open in the reader
  through its token on the `archivist-page` scheme (§9.1). A navigation guard keeps the
  window on the app's own pages (and `blob:` book frames): a file dropped on the window or
  a link never replaces the app; the webview also ignores `dragover`/`drop`.
- **Library sessions**: every opening of a library has a session number
  (`LibraryInfo.session`). The webview names it in every call and the changing commands
  refuse another one, so an action meant for a library that was replaced meanwhile never
  lands on the new one; scan, plan, cloud and index events carry it. A replaced or closed
  library's events stop at once, and the old screen takes no input while another library
  opens. Queries use their own connection behind their own lock, so lists and counts never
  hold the app state while a cancel or a write waits.
- **CI**: GitHub Actions matrix `macos-latest` + `windows-latest`, started by hand
  (`workflow_dispatch`) on a branch before it is merged into `main` (Actions minutes are
  limited; macOS minutes count ×10): `npm ci`, `npm run build` (includes the typecheck), `npm test`, `npm run lint`,
  `scripts/fetch-pdfium.sh` (sets `ARCHIVIST_PDFIUM`, so the real-PDFium tests in
  `crates/archivist-render/tests/pdfium.rs` run), `scripts/build-render-helper.sh`,
  `cargo fmt --check`, `cargo clippy --workspace --all-targets -D warnings`,
  `cargo test --workspace`. The release workflow runs the same checks (on
  `windows-latest` only) before it builds, never builds a version that already has a
  release (a draft included), runs one at a time, and pins its actions by commit. It fetches PDFium (`mac-univ` /
  `win-x64`), builds the helper (universal on macOS), checks that it loads the library
  (`--probe`) and passes the render config to `tauri build`.

## 11. Milestones

| # | Milestone | Done when | Status |
|---|-----------|-----------|--------|
| M0 | Workspace scaffold | Cargo workspace, Tauri app opens a window, CI green on mac + win | done |
| M1 | Core: library + catalog + scan | CLI `archivist init/scan/ls` on a 20k-file test library; rescan with a warm stat cache in seconds; renames/duplicates detected by hash | done |
| M2 | Extractors + ontology inference | CLI `archivist analyze` proposes a sane ontology for comics + TTRPG fixture sets | done |
| M3 | Plan / apply / undo | CLI `archivist plan/apply/undo`; crash-injection tests pass on both OSes | done |
| M4 | App: library browser | open library, browse ontology tree, virtualized grid, inspector, search | done |
| M5 | App: analyze + review + plan | full create → analyze → review → file → undo flow in the UI | done |
| M6 | Polish + release | thumbnails, signed builds, updater | done: covers, stamp handle, `history_at`, release workflow and updater (§10); Windows signing not set up |
| M7 | Tag providers | `TagProvider` trait, command + LLM (OpenAI-compatible) providers, Open Library, cache | done (§7.4): trait, command/LLM/Open Library, per-machine consent, keychain keys, cache, `[providers]` writer, CLI, app Look-ups; Metron and ComicVine in core (app UI for logins pending) |

## 12. Open questions

1. **Default filing mode:** physical moves (proposed default) vs catalog-only.
2. **LLM providers:** is an OpenAI-compatible endpoint plus the command kind enough, or
   is a native Anthropic/Gemini adapter wanted too?
3. ~~Sync folders~~ — decided: libraries may live in sync folders and are opened from
   one machine at a time (machine stamp, warnings, snapshots; §3). No sidecars.
4. ~~CBR/RAR support~~ — decided: read-only (covers and ComicInfo) through `unrar`,
   whose licence permits extraction only (`crates/archivist-core/THIRD-PARTY.md`);
   converting to CBZ is not offered.
5. **Item granularity for comics:** volume (TPB) only, or also single issues?
