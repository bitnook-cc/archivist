# Tauri command contract

The frontend talks to the Rust core only through the commands and events below.
`src/api/tauri.ts` is the single place that calls `invoke()`/`listen()`; `src/api/mock/` implements
the same `Backend` interface (`src/api/backend.ts`) for running in a plain browser.

Conventions

- **Arguments** are passed as one JSON object. Tauri maps camelCase JS keys to snake_case Rust
  parameters automatically (`planId` → `plan_id`).
- **Return values** use camelCase field names: put `#[serde(rename_all = "camelCase")]` on every
  returned struct. Enums are lowercase strings (`#[serde(rename_all = "kebab-case")]` where a value
  contains a dash, e.g. `"alt-format"`, `"catalog-only"`, `"same-name"`).
- **Errors**: return `Result<T, String>`; the string is shown to the user, so write it in plain language.
- **Paths** inside a library are relative to the library root and `/`-separated. Only
  `LibraryInfo.root` / `RecentLibrary.root` are absolute.
- **Hashes** are `"b3:" + lowercase hex`.
- All commands except `core_version`, `presets`, `library_create`, `library_open`,
  `library_close` and `library_recent` act on the currently open library and should fail with
  `"No library is open"` otherwise.
- Types referenced below are defined in `src/api/types.ts` (source of truth for field lists).

Status today: ✅ = implemented in `src-tauri/src/lib.rs`, 🧩 = stub (returns empty results, or a
"not available yet" error for actions) until the named core milestone lands, ⏳ = expected, not
implemented yet.

## Library

| Command | Args | Returns | |
|---|---|---|---|
| `core_version` | – | `string` | ✅ |
| `presets` | – | `PresetInfo[]` `{ id, label, description }` | ✅ |
| `library_create` | `{ root: string, name: string, kind: string }` | `LibraryInfo` `{ root, name, kind, levels: string[], template }` | ✅ |
| `library_open` | `{ root: string }` (any folder inside the library works) | `LibraryInfo` | ✅ |
| `library_close` | – | `null` (stops a running scan, releases the library lock) | ✅ |
| `library_recent` | – | `RecentLibrary[]` `{ root, name, kind, openedAt: ISO string, itemCount?: number }`, most recent first | ✅ |
| `library_stats` | – | `LibraryStats` `{ all, review, unsorted, duplicates, missing, toOrganize, accepted }` (all numbers) | ✅ |

`library_create` and `library_open` should also make that library the "open" one and add it to the
recent list. Both start a scan (followed by analysis) themselves, so new files get a suggested place
without the user asking; the UI may also call `scan_start` right after, which is a no-op while a scan
is running. Opening a library closes the previous one.
The recent list keeps 10 entries and drops folders that no longer contain `.archivist/`.

Smart-list definitions used by `library_stats` and `items_query.list`:

- `review`: items with `status = "proposed"`
- `accepted` (stat only): items with `status = "accepted"`: placed in the hierarchy in review, files
  not moved yet (M3's plan picks them up)
- `unsorted`: items with `status = "inbox"` (no suggestion)
- `duplicates`: items with a blob that has more than one location
- `missing`: items with content whose path is `missing` and that has no other present (or pending)
  copy (a deleted duplicate copy does not make an item missing)
- `toOrganize`: `status = "filed"` items whose files are not at their rendered template path

## Scanning

| Command | Args | Returns | |
|---|---|---|---|
| `scan_start` | – | `null` (returns immediately; work runs in the background) | ✅ |
| `scan_cancel` | – | `null` | ✅ |

Event **`scan://progress`**, payload `ScanProgress`:

```jsonc
{
  "phase": "walking" | "hashing" | "analyzing" | "done" | "cancelled" | "error",
  "step": "finishing" | "extracting" | "grouping" | "resolving" | "writing",  // only while "analyzing"
  "done": 1240, "total": 5000,          // files (items while "resolving"); 0 = unknown;
                                        // total may grow during "walking"
  "currentPath": "Marvel/…/x.cbz",      // or null
  "newItems": 12,                       // on "done": items added by this scan
  "needsReview": 48,                    // on "done": items now in Needs review
  "error": "…"                          // only on "error"
}
```

Emit at most ~10 events per second (phase/step changes always go out). Exactly one terminal event
(`done`, `cancelled` or `error`). `scan_start` while a scan runs is a no-op.

Every successful scan is followed by analysis on the same background thread (`Library::analyze`):
`analyzing` with `step` `finishing` (marking vanished files), then `extracting` (reading embedded
metadata; done/total = files), `grouping`, `resolving` (done/total = items), `writing`. `scan_cancel`
stops either part; a cancelled analysis ends with `cancelled` (the scan's results are kept). An
analysis failure ends with `error`.

**Writes while scanning.** The scan thread holds the library (write connection) for scan + analysis,
and analysis would race with review decisions, so every ontology/review *write* command fails with
"Archivist is still sorting your files. You can make changes as soon as it's done." while a scan
runs. Reads keep working. The UI disables those buttons with that text as a tooltip.

## Items

| Command | Args | Returns | |
|---|---|---|---|
| `items_query` | `{ query: ItemQuery }` | `ItemPage` | ✅ |
| `item_get` | `{ uid: string }` | `Item` | ✅ |

```jsonc
// ItemQuery (all optional)
{ "list": "all" | "review" | "unsorted" | "duplicates" | "missing",
  "nodeId": 42,                // hierarchy node (includes descendants) or free tag
  "search": "saga 2012",       // FTS over title, path, tags; terms are ANDed
  "sort": "title" | "added" | "size",   // default title (natural sort)
  "cursor": null | "opaque",   // keyset cursor from the previous page
  "limit": 400 }

// ItemPage
{ "items": ItemSummary[], "total": 2003, "nextCursor": "opaque" | null }

// ItemSummary
{ "uid": "itm_…", "title": "Saga v01", "status": "inbox" | "proposed" | "accepted" | "filed",
  "path": [ { "id": 1, "type": "publisher", "name": "Image" }, { "id": 7, "type": "series", "name": "Saga" } ],
  "fields": { "volume": "1", "year": "2012" },     // string values
  "thumb": "asset://…" | null,
  "fileCount": 1, "size": 123456789, "duplicate": false, "missing": false }

// Item = ItemSummary + 
{ "files": [ { "hash": "b3:…", "path": "Image/Saga/Saga v01.cbz", "size": 123, "role": "main" | "alt-format" | "supplement" | "extra",
               "preferred": true, "mediaType": "application/zip", "state": "present" | "pending" | "missing" } ],
  "signals": [ { "source": "comicinfo", "key": "series", "value": "Saga", "confidence": 0.95,
                 "text": "ComicInfo says series is “Saga”" } ],   // "Why here?" clues
  "tags": [ { "id": 90, "type": "genre", "name": "Sci-Fi" } ] }
```

For `status = "proposed"` items, `item_get` and `items_query` return the *suggested* breadcrumb in
`path`; for placed items the node path of their leaf.

`signals` are plain-language clues (`text`, plus the raw `source`/`key`/`value`/`confidence`): for
proposed items the reasons behind the suggestion (`source` may also be `"filename tag"` or
`"inferred"` = implied by an already known deeper node), otherwise what the main file's folder and
name say. Confidence is never shown as a number: the UI maps it to words (`≥ 0.8` Sure, `≥ 0.5`
Likely, else Unsure; clues: strong/good/weak).

Not yet: `tags` is empty (no free-tag types in the presets, and no core reader for item tags),
`thumb` is null. `sort: "title"` is case-insensitive, not natural. `sort: "added"` is newest first,
`"size"` largest first.

## Ontology

| Command | Args | Returns | |
|---|---|---|---|
| `ontology_tree` | – | `OntologyTree` | ✅ |
| `node_create` | `{ type: string, name: string, parentId: number \| null }` | `OntologyNode` (status `confirmed`; an existing node with that name/alias there is returned instead) | ✅ |
| `node_confirm` | `{ id: number }` | `null` (also confirms its ancestors) | ✅ |
| `node_rename` | `{ id: number, name: string }` | `null` (also confirms; old name becomes an alias; fails if a sibling has that name → merge instead) | ✅ |
| `node_merge` | `{ id: number, intoId: number }` | `null` (items, suggestions + children move to `intoId`, same-name children merge recursively, `id`'s name becomes an alias, `intoId` is confirmed; same type only) | ✅ |
| `node_move` | `{ id: number, parentId: number \| null }` | `null` (with its subtree; confirms it) | ✅ |
| `node_reject` | `{ id: number }` | `null` (node + descendants removed; affected items go back to `inbox`; the name is not proposed again) | ✅ |

```jsonc
// OntologyTree — flat list, the UI builds the tree
{ "types": [ { "id": "publisher", "label": "Publisher", "hierarchical": true },
             { "id": "genre", "label": "Genre", "hierarchical": false } ],   // hierarchical types in level order
  "nodes": [ { "id": 1, "type": "publisher", "name": "Image", "parentId": null,
               "count": 412,                 // items placed at or below this node (free tags: tagged items)
               "pending": 12,                // items with a pending suggestion at or below this node
               "status": "confirmed" | "proposed" } ] }
```

Analysis creates `proposed` nodes only for names some item is suggested under (unused seed
vocabulary never appears). Accepting an item confirms the nodes on its path. Node types are the
schema levels minus a last level that names the item itself (TTRPG `product` is a field).

## Review

| Command | Args | Returns | |
|---|---|---|---|
| `proposals_list` | – | `Proposals` | ✅ |
| `proposal_accept` | `{ ids: number[], nodeId: number \| null }` | `number` (items placed) | ✅ |
| `proposal_accept_all` | `{ minConfidence: number \| null }` (default 0.8 = "Sure") | `number` (items accepted) | ✅ |
| `proposal_reject` | `{ ids: number[] }` | `number` (items go back to `inbox`; the rejected path is remembered) | ✅ |

Proposal ids are item ids (one pending suggestion per item). `proposal_accept` with `nodeId: null`
accepts each item's suggestion (its leaf node and fields, e.g. the cleaned-up title and volume) and
confirms the proposed nodes on the path. With `nodeId` it is a user correction: the item goes under
that node with the suggested fields, a `user` signal is recorded and the extracted names become
aliases, so re-analysis learns from it. Either way the item's status becomes `"accepted"`; it does
**not** move files, that is `plan_*`. Ids without a pending suggestion (already reviewed) are
skipped; suggestions without any path are only accepted with a `nodeId`.

```jsonc
// Proposals
{ "items": [ { "id": 17, "item": ItemSummary,      // with the suggested title, fields and path
               "confidence": 0.93,
               "suggestion": [ { "id": 1, "type": "system", "name": "D&D", "isNew": false }, … ],  // may be []
               "signals": Signal[],                   // clues with `text`, strongest first
               "fileName": "PHB.pdf" } ],             // sorted by confidence desc
  "nodes": [ { "node": OntologyNode,               // status "proposed"
               "parentPath": NodeRef[], "itemCount": 4,
               "examples": ["Battlecats v01", "…"],   // up to 3 item titles
               "similar": NodeRef[] } ] }             // look-alike siblings (same type and parent) to merge into
```

`similar` uses the core's name similarity (normalized Levenshtein, word order ignored) or one name
being the other plus words ("Sprocket Press" / "Sprocket Press Comics"); confirmed nodes come first,
and between two proposed look-alikes only the smaller one gets the hint. Nodes with hints are listed
first, then by item count.

## Organize (plan → apply → undo)

| Command | Args | Returns | |
|---|---|---|---|
| `plan_build` | – | `PlanPreview` | 🧩 M3 |
| `plan_apply` | `{ planId: string, exclude: string[] }` (item uids to skip) | `HistoryEntry` (resolves when finished) | 🧩 M3 |
| `plan_undo` | `{ historyId: string }` | `null` (resolves when finished) | 🧩 M3 |
| `history_list` | – | `HistoryEntry[]`, newest first | 🧩 M3 |

```jsonc
// PlanPreview
{ "id": "plan_…",
  "moves": [ { "itemUid": "itm_…", "hash": "b3:…", "from": "Downloads/saga_v01.cbz", "to": "Image/Saga/Saga v01.cbz", "size": 123 } ],
  "collisions": [ { "target": "Image/Invincible/Invincible v05.cbz",
                    "sources": ["Downloads/a.cbz", "Old Drive/b.cbz"],
                    "reason": "same-name" | "case-only" | "exists" } ],   // these files are NOT in moves
  "newFolders": 14 }

// HistoryEntry
{ "id": "…", "appliedAt": "2026-11-21T10:00:00Z", "moves": 132, "folders": 14,
  "status": "applied" | "undone" | "partial", "summary": "Image, Marvel and 3 more" }
```

Event **`plan://progress`**, payload `PlanProgress`, emitted during `plan_apply` and `plan_undo`:

```jsonc
{ "planId": "plan_…" /* or historyId when undoing */, "done": 45, "total": 132,
  "current": "Image/Saga/Saga v01.cbz" | null,
  "phase": "applying" | "undoing" | "done" | "error", "error": "…" }
```

Until M3, `plan_build` returns an empty plan (`id: "plan_empty"`) and `history_list` an empty list.

`plan_apply` should reject with a plain message if the plan is stale (e.g. "This preview is out of
date. Please review it again.").

## Settings

| Command | Args | Returns | |
|---|---|---|---|
| `settings_get` | – | `LibrarySettings` | ✅ |
| `settings_save` | `{ settings: LibrarySettings }` | `LibraryInfo` (updated) | ✅ |

```jsonc
// LibrarySettings (mirrors library.toml)
{ "name": "My Comics", "kind": "comics",
  "levels": ["publisher", "series"],
  "template": "{publisher}/{series}/{series} v{volume:02}.{ext}",
  "fallback": "_Unsorted/{original_path}",
  "filingMode": "move" | "catalog-only",
  "ignore": ["**/Scans in progress/**"],
  "providers": [ { "id": "llm-local", "kind": "builtin" | "llm" | "command", "label": "Local AI",
                   "enabled": true, "endpoint": "http://localhost:11434/v1", "model": "qwen2.5:14b",
                   "command": ["python", "tools/tag.py"],
                   "sends": "File name and the first 4,000 characters of text" } ] }
```

Secrets (API keys) are never part of this payload; they live in the OS keychain.

`settings_save` validates (non-empty name, lowercase level ids, valid ignore globs, known filing
mode), rewrites `library.toml` atomically keeping unknown sections and comments, and reopens the
library. It is refused while a scan runs. `kind` is not changed. `providers` is ignored on save and
returned as `[]` until M7.

## Files

| Command | Args | Returns | |
|---|---|---|---|
| `open_path` | `{ path: string }` (library-relative) | `null` — opens in the default app | ✅ |
| `reveal_path` | `{ path: string }` (library-relative) | `null` — shows in Finder / Explorer | ✅ |

Both refuse paths that escape the library root, point into `.archivist/`, or are not a catalogued
file. The webview has no opener permission; this is done in Rust.

## Menu events

The native menu emits **`menu://<id>`** (no payload) for: `new-library`, `open-library`,
`close-library`, `rescan`, `settings`, `find`, `toggle-inspector`. Library-only items are disabled
while no library is open. The frontend handles them in `src/state/useMenuEvents.ts` via
`Backend.onMenu`.

## Not commands

- Folder picking uses `@tauri-apps/plugin-dialog` `open({ directory: true })` directly.
- Thumbnails: `ItemSummary.thumb` should be a URL the webview can load (e.g. `convertFileSrc()` of
  `.archivist/thumbs/<hash>.webp`, or a custom `thumb://` protocol); `null` shows a generated cover.
