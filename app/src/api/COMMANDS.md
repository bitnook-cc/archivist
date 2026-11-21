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
| `library_stats` | – | `LibraryStats` `{ all, review, unsorted, duplicates, missing, toOrganize }` (all numbers) | ✅ |

`library_create` and `library_open` should also make that library the "open" one and add it to the
recent list. `library_create` starts the first scan itself; the UI also calls `scan_start` right
after, which is a no-op while a scan is running. Opening a library closes the previous one.
The recent list keeps 10 entries and drops folders that no longer contain `.archivist/`.

Smart-list definitions used by `library_stats` and `items_query.list`:

- `review`: items with `status = "proposed"`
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
  "done": 1240, "total": 5000,          // files; total may grow during "walking"
  "currentPath": "Marvel/…/x.cbz",      // or null
  "newItems": 12,                       // on "done": items added by this scan
  "needsReview": 48,                    // on "done": items now in Needs review
  "error": "…"                          // only on "error"
}
```

Emit at most ~10 events per second. Exactly one terminal event (`done`, `cancelled` or `error`).
`scan_start` while a scan runs is a no-op. Until analysis lands (M2), `analyzing` is the short
wrap-up phase (marking vanished files) and `needsReview` is always 0.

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
{ "uid": "itm_…", "title": "Saga v01", "status": "inbox" | "proposed" | "filed",
  "path": [ { "id": 1, "type": "publisher", "name": "Image" }, { "id": 7, "type": "series", "name": "Saga" } ],
  "fields": { "volume": "1", "year": "2012" },     // string values
  "thumb": "asset://…" | null,
  "fileCount": 1, "size": 123456789, "duplicate": false, "missing": false }

// Item = ItemSummary + 
{ "files": [ { "hash": "b3:…", "path": "Image/Saga/Saga v01.cbz", "size": 123, "role": "main" | "alt-format" | "supplement" | "extra",
               "preferred": true, "mediaType": "application/zip", "state": "present" | "pending" | "missing" } ],
  "signals": [ { "source": "comicinfo", "key": "series", "value": "Saga", "confidence": 0.95 } ],
  "tags": [ { "id": 90, "type": "genre", "name": "Sci-Fi" } ] }
```

For `status = "proposed"` items, `item_get` returns the *suggested* breadcrumb in `path`.

Until M2: `path`, `signals` and `tags` are empty, `thumb` is null. `sort: "title"` is
case-insensitive, not natural. `sort: "added"` is newest first, `"size"` largest first.

## Ontology

| Command | Args | Returns | |
|---|---|---|---|
| `ontology_tree` | – | `OntologyTree` | 🧩 M2 |
| `node_create` | `{ type: string, name: string, parentId: number \| null }` | `OntologyNode` (status `confirmed`) | 🧩 M2 |
| `node_confirm` | `{ id: number }` | `null` | 🧩 M2 |
| `node_rename` | `{ id: number, name: string }` | `null` (also confirms; old name becomes an alias) | 🧩 M2 |
| `node_merge` | `{ id: number, intoId: number }` | `null` (items + children move to `intoId`, same-name children merge recursively, `id`'s name becomes an alias) | 🧩 M2 |
| `node_reject` | `{ id: number }` | `null` (node + descendants removed; affected items go back to `inbox`) | 🧩 M2 |

```jsonc
// OntologyTree — flat list, the UI builds the tree
{ "types": [ { "id": "publisher", "label": "Publisher", "hierarchical": true },
             { "id": "genre", "label": "Genre", "hierarchical": false } ],   // hierarchical types in level order
  "nodes": [ { "id": 1, "type": "publisher", "name": "Image", "parentId": null,
               "count": 412,                 // items at or below this node (free tags: tagged items)
               "status": "confirmed" | "proposed" } ] }
```

## Review

| Command | Args | Returns | |
|---|---|---|---|
| `proposals_list` | – | `Proposals` | 🧩 M2 |
| `proposal_accept` | `{ ids: number[], nodeId: number \| null }` | `null` | 🧩 M2 |
| `proposal_reject` | `{ ids: number[] }` | `null` (items go back to `inbox`) | 🧩 M2 |

`proposal_accept` sets each item's leaf node to the suggestion (or to `nodeId` when the user picked a
different place), confirms any proposed ancestor nodes, records a `user` signal, and sets
`status = "filed"`. It does **not** move files; that is `plan_*`.

```jsonc
// Proposals
{ "items": [ { "id": 17, "item": ItemSummary, "confidence": 0.93,
               "suggestion": [ { "id": 1, "type": "system", "name": "D&D", "isNew": false }, … ],
               "signals": Signal[], "fileName": "PHB.pdf" } ],          // sorted by confidence desc
  "nodes": [ { "node": OntologyNode,               // status "proposed"
               "parentPath": NodeRef[], "itemCount": 4,
               "examples": ["Battlecats v01", "…"],   // up to 3 item titles
               "similar": NodeRef[] } ] }             // confirmed nodes of the same type that look alike (merge hints)
```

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
