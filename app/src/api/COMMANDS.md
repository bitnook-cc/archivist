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
- All commands except `core_version`, `presets`, `folder_pick`, `library_create`, `library_open`,
  `library_restore_backup`, `library_close`, `library_recent*`, `updater_enabled`,
  `app_prepare_update` and `app_restart` act on the currently open library and should fail with
  `"No library is open"` otherwise.
- **Sessions (S13).** Every opening of a library has a number, `LibraryInfo.session`. `tauri.ts`
  adds `session` to every call; the commands that change something (review, ontology, tags,
  settings, scans, Organize, backups, cloud, look-ups, `item_set_reading`, `item_set_cover`, `library_delete`) refuse a session that is
  not the open one with "Another library was opened in the meantime, so nothing was changed. Please
  try again." Calls without `session` are not checked. `scan://progress`, `plan://progress` and
  `cloud://progress` carry `session`, and the UI ignores events of another opening. When a library
  is replaced or closed, its scan, look-up and cloud events stop at once. While another library
  opens, the UI makes the one still on screen take no input.
- Types referenced below are defined in `src/api/types.ts` (source of truth for field lists).

Status today: ✅ = implemented in `src-tauri/src/lib.rs`.

## Library

| Command | Args | Returns | |
|---|---|---|---|
| `core_version` | – | `string` | ✅ |
| `presets` | – | `PresetInfo[]` `{ id, label, description }` | ✅ |
| `folder_pick` | `{ title: string }` | `string \| null` — native folder dialog, shown by the core | ✅ |
| `folder_guess` | `{ root: string }` (from `folder_pick`) | `FolderGuess` `{ kind: string \| null, mostly: "videos" \| "comics" \| "ebooks" \| "pdfs" \| "images" \| "audio" \| null, count, files }`: what the folder seems to hold, by its files’ names only (nothing is read or downloaded); `kind` is the preset that fits, `null` when unclear | ✅ |
| `library_create` | `{ root: string, name: string, kind: string, organize?: boolean }` (`root` from `folder_pick`; `organize` default `false`: files stay where they are, design §6) | `LibraryInfo` `{ root, name, kind, levels: string[], tagLevels: string[], template, organize: boolean, extensions: string[], warnings: LibraryWarning[], session: number }` (`extensions`: what the scan looks for, `[]` = every file) | ✅ |
| `library_open` | `{ root: string, force?: boolean }` (any folder inside the library; picked or on the recent list) | `OpenOutcome` | ✅ |
| `library_restore_backup` | `{ root: string, id: string, force?: boolean }` (library not open) | `OpenOutcome` — restores that snapshot, then opens. `open-elsewhere` when another computer seems to have it open: the UI offers "Restore anyway" (`force: true`) | ✅ |
| `library_new_catalog` | `{ root: string, force?: boolean }` | `OpenOutcome` — opens a library whose records are missing (`catalog-damaged` with `missing`) with new, empty ones ("Start new, empty records") | ✅ |
| `library_close` | – | `null` (stops a running scan, releases the library lock); refused while organizing | ✅ |
| `library_delete` | – (session) | `LibraryDeleted` `{ name, root, indexBytes, metaBytes, leftover: string \| null, error: string \| null }` — deletes the open library's `.archivist` folder and its search index on this computer; the user's files are never touched. Refused (rejects, the library stays open) while a scan, Organize or look-ups run, while an Organize run is interrupted, or while another computer has the library open. Otherwise the library is closed like `library_close` first; `error` set means it was closed but not deleted; `leftover` names what a program still held (no longer a library). Removes it from the recent list | ✅ |
| `library_recent` | – | `RecentLibrary[]` `{ root, name, kind, openedAt: ISO string, itemCount?: number, available: boolean }`, most recent first | ✅ |
| `library_recent_remove` | `{ root: string }` | `null` | ✅ |
| `library_stats` | – | `LibraryStats` `{ all, review, unsorted, duplicates, missing, toOrganize, accepted, searchable }` (all numbers; `searchable`: items with a PDF or EPUB, for "Inside files") | ✅ |

**Which folders.** The webview has no filesystem access: `library_create` only accepts a folder
returned by `folder_pick` in this session; `library_open` / `library_restore_backup` also accept a
library on the recent list. Anything else fails with "Please choose the folder again."

`library_create` and `library_open` make that library the "open" one and add it to the recent list.
The **new library is opened first** and swapped in on success, so a failed open leaves the previous
library open and working. Both start the first scan (followed by analysis) themselves — they are the
only place that does; the UI does not call `scan_start` after them. The scan on open is held back
while an organize run is interrupted (see `journal_pending`); it starts once the user finished or
put back that run.

```jsonc
// OpenOutcome
{ "kind": "opened", "info": LibraryInfo }
{ "kind": "open-elsewhere", "host": "STUDIO-PC", "since": "ISO" }   // another computer has it open → offer "Open anyway" (force: true)
{ "kind": "catalog-damaged", "wrongLibrary": false, "missing": false, // missing: the records aren't there at all → also offer library_new_catalog
  "backup": { "id": "…", "createdAt": "ISO", "size": 123 } | null } // offer "Restore the latest backup" (library_restore_backup)
{ "kind": "closed", "message": "…" }  // backup_restore only: closed, and it couldn't be opened again

// LibraryWarning (LibraryInfo.warnings), found when the library was opened
{ "kind": "sync-folder" } | { "kind": "network-share" } | { "kind": "conflict-copy", "file": "…" }
| { "kind": "took-over", "host": "…", "since": 0 } | { "kind": "not-closed-cleanly" }
| { "kind": "snapshot-failed", "detail": "…" } | { "kind": "restore-recovered" }   // kinds the UI doesn't know are not shown
| { "kind": "took-over", "host": "…", "since": 1795239572 /* unix s */ } | { "kind": "not-closed-cleanly" }
```

While a library is open the shell refreshes its machine stamp about once a minute through a
`StampHandle` (no library lock, so it keeps going during long scans and Organize runs).

The recent list keeps 10 entries. A folder that is there but no longer a library is dropped; one that
can't be reached (unplugged drive) stays with `available: false` until removed. The list is the
core's (`archivist_core::recent`), kept as `recent.json` in the per-user settings folder
(`%APPDATA%\Archivist`, `~/Library/Application Support/Archivist`; design §3), so the CLI's
`archivist recent` shows the same libraries.

Smart-list definitions used by `library_stats` and `items_query.list`:

- `review`: items with `status = "proposed"`
- `accepted` (stat only): items with `status = "accepted"`: placed in the hierarchy in review, files
  not moved yet (M3's plan picks them up)
- `unsorted`: items with `status = "inbox"` (no suggestion)
- `duplicates`: items with a blob that has more than one location
- `missing`: items with content whose path is `missing` and that has no other present (or pending)
  copy (a deleted duplicate copy does not make an item missing)
- `toOrganize`: `status = "filed"` items whose files are not at their rendered template path (0 in
  catalog-only mode); "ready to organize" in the UI is `accepted + toOrganize`

Event **`library://taken-over`**, payload `{ "session": 4, "host": "STUDIO-PC" }`: another computer
opened the library while it was open here (its stamp replaced ours, noticed by the heartbeat). The
shell closes it here; the UI leaves it and says so calmly.

## Scanning

| Command | Args | Returns | |
|---|---|---|---|
| `scan_start` | `{ auto?: boolean }` (`auto`: the UI starts it by itself after `library://files-changed`) | `null` (returns immediately; work runs in the background) | ✅ |
| `scan_confirm_missing` | – | `null` — rescan that marks vanished files missing after a `suspiciousVanish` | ✅ |
| `scan_cancel` | – | `null` | ✅ |
| `scan_status` | – | `ScanProgress \| null` — the scan's latest progress; once it ended, its terminal event (so a scan that finished before the UI listened is not missed). `null` before the first scan | ✅ |

Event **`library://files-changed`**, payload `{ "session": 4 }`: files in the library's folders
changed on disk and are no longer being written (`watch.rs`; off with `watch: false` in the
settings). The UI starts a scan when the user isn't in the middle of something
(`useAutoScan.ts`). Archivist's own moves and downloads don't cause it.

Event **`scan://progress`**, payload `ScanProgress`:

```jsonc
{
  "phase": "walking" | "hashing" | "analyzing" | "done" | "cancelled" | "error",
  "step": "finishing" | "extracting" | "grouping" | "resolving" | "writing",  // only while "analyzing"
  "done": 1240, "total": 5000,          // files (items while "resolving"); 0 = unknown;
                                        // total may grow during "walking"
  "currentPath": "Marvel/…/x.cbz",      // or null
  "auto": true,                         // when it started by itself (shown only if it takes a while)
  "newItems": 12,                       // on "done": items added by this scan
  "needsReview": 48,                    // on "done": items now in Needs review
  "unreadable": 3, "unreadablePaths": ["…"],   // on "done", when > 0: files that couldn't be read
  "detailsUnreadable": 2,               // on "done", when > 0: files whose details couldn't be read
  "vanished": 4100, "suspiciousVanish": true,  // on "done": most files gone at once → nothing marked missing;
                                        // the UI asks, then calls scan_confirm_missing
  "excluded": 12,                       // on "done", when > 0: known files the skip rules now leave out
  "skippedEmpty": 3,                    // on "done", when > 0: empty files left out
  "unavailableFolders": ["Movies 2"],   // on "done", when any: additional folders that are not there;
                                        // their files were left as they were
  "parked": ["Image/.archivist-…-3.tmp"], // on "done", when any: files an interrupted organize left
                                        // under a temporary name (shown in the scan notice)
  "onlineOnly": 42,                     // on "done", when > 0: online-only cloud files (Dropbox,
  "onlineOnlyPaths": ["Image/…/x.cbz"], // OneDrive, iCloud) never read, and the first 50 paths; they
                                        // are greyed placeholder items. The UI shows a dismissible
                                        // notice, again only when the count changed since it was
                                        // dismissed (remembered per library). Nothing is downloaded.
  "error": "…"                          // only on "error"
}
```

A panic on the scan thread ends the scan with an `error` event (the library never stays "busy").
Closing or switching libraries cancels a running scan quietly: no further events for it.

Emit at most ~10 events per second (phase/step changes always go out). Exactly one terminal event
(`done`, `cancelled` or `error`). `scan_start` while a scan runs is a no-op.

`scan_start` (and `scan_confirm_missing`) is refused while an organize is interrupted, with the
interrupted message below; the UI then shows the finish / put-everything-back prompt.

Every successful scan is followed by analysis on the same background thread (`Library::analyze`):
`analyzing` with `step` `finishing` (marking vanished files), then `extracting` (reading embedded
metadata; done/total = files), `grouping`, `resolving` (done/total = items), `writing`. `scan_cancel`
stops either part within about a second (it answers at once: it never waits for the state lock); a
cancelled scan or analysis ends with `cancelled`, whose `newItems` counts the items the batches
committed before the cancel made (they are kept; the next scan resumes). No covers, look-ups or
indexing follow a cancelled scan. An analysis failure ends with `error`.

**Writes while scanning.** The scan thread holds the library (write connection) for scan + analysis,
and analysis would race with review decisions, so every ontology/review *write* command fails with
"Archivist is still sorting your files. You can make changes as soon as it's done." while a scan
runs. Reads keep working. The UI disables those buttons with that text as a tooltip.

## Items

| Command | Args | Returns | |
|---|---|---|---|
| `items_query` | `{ query: ItemQuery }` | `ItemPage` | ✅ |
| `item_get` | `{ uid: string }` | `Item` (with `cloud`: what Details offers, see "Cloud files") | ✅ |
| `shows_list` | – | `Show[]` `{ key, name, episodes, watched, watching, seasons: { name, episodes, watched }[], coverUid, next: { uid, code, title } \| null, thumb, nextThumb }`: a TV library’s shows by name, videos of no show last (`key` `""`). `next` is the first unwatched episode of a show that was begun; `thumb` its poster, else its first episode’s cover | ✅ |
| `items_set_reading` | `{ uids: string[] }` or `{ show: string, season?: string }`, and `reading` | `number` of items changed: marks many at once ("Mark season as watched") | ✅ |

```jsonc
// ItemQuery (all optional)
{ "list": "all" | "review" | "unsorted" | "matched" | "duplicates" | "missing",
  "place": [3, 42],            // a tree row's path: items with every one of these values (design §4.3), or [tag id]
  "search": "saga 2012",       // FTS over title, path, places, tag names and aliases; terms are ANDed
  "tags": ["t:12", "t:40", "d:1990", "f:PDF", "s:read"],   // tag filters (FacetValue.key): values of one group ORed, groups ANDed
  "show": "the wire",          // the episodes of a show (Show.key), in order unless "sort" is given
  "sort": "title" | "added" | "size" | "year" | "aired",   // default title (natural sort)
  "reverse": false,            // the other way round
  "cursor": null | "opaque",   // keyset cursor from the previous page
  "limit": 400 }

// ItemPage
{ "items": ItemSummary[], "total": 2003, "nextCursor": "opaque" | null }

// ItemSummary
{ "uid": "itm_…", "title": "Saga v01", "status": "inbox" | "proposed" | "kept" | "accepted" | "filed",
  "path": [ { "id": 1, "type": "publisher", "name": "Image" }, { "id": 7, "type": "series", "name": "Saga" } ],
  "fields": { "volume": "1", "year": "2012" },     // string values
  "facts": { "author": "…", "show": "…", "quality": "1080p" },   // what tells its kind apart, from its tags, place and names
  "folder": "Image/Saga", "added": "2026-01-01T…",   // its main file’s folder; when it was first seen
  "thumb": "/abs/…/.archivist/thumbs/ab/<hash>-256.jpg" | null,   // file path; the webview converts it
  "thumbLarge": "/abs/…/<hash>-512.jpg" | null,
  "fileCount": 1, "size": 123456789, "duplicate": false, "missing": false,
  "onlineOnly": false,    // nothing of it is on this computer: online-only cloud files. Usually a
                          // placeholder item (a file never read: titled and placed by its name only,
                          // no cover, no look-ups, never moved by Organize); shown greyed with a
                          // cloud badge ("Online only")
  "reading": "unmarked" | "reading" | "read",   // see Reader below
  "progress": 0.42 | null,                       // how far it was read in the app (0..1)
  "readKind": "comic" | "image" | "pdf" | "epub" | null,    // the reader it opens in; null: open_path only
  "formats": [ { "format": "CBZ", "namedAs": "cbr" }, { "format": "PDF", "namedAs": null } ] }
          // file types of its main and alt-format files, preferred first, each once (may be [])

// Item = ItemSummary + 
{ "files": [ { "hash": "b3:…", "path": "Image/Saga/Saga v01.cbz", "size": 123, "role": "main" | "alt-format" | "supplement" | "extra",
               "preferred": true, "mediaType": "application/zip", "state": "present" | "pending" | "missing",
               "format": "CBZ" | null, "namedAs": "cbr" | null } ],
               // "pending" = online-only. A file never read has "hash": "" and "mediaType": "".
               // format: what the file is (below); namedAs: its extension when that names
               // another type.
               // open_path on it makes the cloud app download it ("Open (downloads it)");
               // reveal_path doesn't.
  "signals": [ { "source": "comicinfo", "key": "series", "value": "Saga", "confidence": 0.95,
                 "text": "ComicInfo says series is “Saga”" } ],   // "Why here?" clues
  "tags": [ { "id": 90, "facet": "genre", "name": "Science Fiction", "source": "comicinfo" } ],
          // applied tags of the active tag groups, in group order; source: comicinfo | opf |
          // pdfinfo | filename (read from the file) | provider:<id> (a look-up) | user
  "details": { "year": "1988", "series_year": "1988", "issue": "1", "pages": "24" } }
          // fields (one value each): the item's own over the suggested ones, strings
```

**File types** (`format`, design §9 "File types"): from the sniffed media type, so a file shows what it
really is — `PDF`, `CBZ`, `CBR`, `CB7`, `EPUB`, `ZIP`, `RAR`, `7Z`, `MOBI`, `AZW3`, `JPG`, `PNG`, `GIF`,
`WEBP`, `TIFF`, `TXT`, `HTML`… A `.cbr` that is really a ZIP is `{ "format": "CBZ", "namedAs": "cbr" }`
(the UI: "Named .cbr, actually a ZIP comic"); `namedAs` is set only when the extension names another
known type (`.jpeg` for a JPEG is not misnamed; `.bin` is not a type). Content that wasn't recognised
(`application/octet-stream`) and online-only files never read (no media type) use the extension (1–5
letters/digits, upper case; `jpeg` → `JPG`), else `null`. An item's `formats` are its main and
alternative-format files' types, the preferred file first, each type once; extras and supplements count
only when it has nothing else.

For `status = "proposed"` items, `item_get` and `items_query` return the *suggested* breadcrumb in
`path`; for placed items the node path of their leaf.

`signals` are plain-language clues (`text`, plus the raw `source`/`key`/`value`/`confidence`): for
proposed items the reasons behind the suggestion (`source` may also be `"filename tag"` or
`"inferred"` = implied by an already known deeper node), otherwise what the main file's folder and
name say. Confidence is never shown as a number: the UI maps it to words (`≥ 0.8` Sure, `≥ 0.5`
Likely, else Unsure; clues: strong/good/weak).

`sort: "title"` is natural (`v2` before `v10`), case- and accent-insensitive. `sort: "added"` is
newest first, `"size"` largest first.

## Tags

Tag groups ("facets" in the code; the UI says "tags" and shows the group's label) and their tags,
design §4.2. Tags read from the file itself (ComicInfo, EPUB OPF, PDF info, the file name) are applied
by every analysis; look-up tags are applied when a look-up answers, labelled with their source. The
user's own tags and removals always win: a removed tag is never added back by re-reading the file or
asking a look-up again. Tag values are ontology nodes, so `node_rename` and `node_merge` rename and
merge them (the old name stays an alias).

| Command | Args | Returns | |
|---|---|---|---|
| `facets_list` | – | `Facet[]` `{ id, label, values, items, folderLevel, derived }`: all tag groups (empty ones too) in display order, then Decade (`derived: true`) | ✅ |
| `facet_add` | `{ label: string }` | `Facet` (id made from the label, e.g. `story_arc`) | ✅ |
| `facet_rename` | `{ id, label }` | `null` | ✅ |
| `facet_remove` | `{ id }` | `number`: items that lost tags. Refused for a group used as a folder level | ✅ |
| `facet_counts` | `{ query: ItemQuery, facet: string \| null, limit: number \| null }` | `FacetCounts[]` `{ id, label, total, values: { key, name, count }[] }` | ✅ |
| `tag_values` | `{ facet, search: string \| null, limit: number \| null }` | `TagValue[]` `{ id, name, count }`, most used first | ✅ |
| `item_tag_add` | `{ uid, facet, name }` | `ItemTag` (`source: "user"`): an existing value (by name, alias or known spelling), else a new one | ✅ |
| `item_tag_remove` | `{ uid, id }` | `null`: removed for good (a tombstone) | ✅ |
| `tags_remove_source` | `{ source }` (e.g. `"provider:comicvine"`) | `number` of tags removed (for good) | ✅ |
| `tag_source_counts` | – | `{ [source]: number }` applied tags per source | ✅ |
| `library_folders` | – | `LibraryFolder[]` `{ name, path: string \| null, hint, available, items }`: the library's additional folders. Catalog paths of files in one start with its name and a colon (`"Movies 2:/Heat (1995)/…"`). `path` is where it is on this computer (`null`: not located here yet; `hint` is what `library.toml` says, never used on its own) | ✅ |
| `library_folder_add` | `{ path }` (from `folder_pick`) | `string`: its name; a scan starts. Refused when it overlaps a folder of this or another library | ✅ |
| `library_folder_locate` | `{ name, path }` (from `folder_pick`) | `null`: the folder is there now; a scan starts | ✅ |
| `library_folder_remove` | `{ name }` | `ForgetReport` `{ items, files }`: forgets its files, and the items without a file elsewhere; nothing on disk changes | ✅ |
| `folders_list` | – | `FolderInfo[]` `{ path, items }`: the library's folders on disk that hold items (`"D&D/5e"`), by path | ✅ |
| `open_folder` | `{ path }` | `null`: opens one of `folders_list`'s folders in the file manager | ✅ |
| `selection_tags` | `{ uids }` | `SelectionTag[]` `{ id, facet, name, count }`: tags the items have, on how many | ✅ |
| `items_tag_add` | `{ uids, facet, name }` | `{ tag: ItemTag, report: BulkTagReport }` (`source: "user"`; a type replaces each item's type) | ✅ |
| `items_tag_remove` | `{ uids, id }` | `number` of items that had it (removed for good) | ✅ |
| `subfolder_tags` | `{ folder, facet }` (`""` = the library folder) | `SubfolderTag[]` `{ folder, value, known, items }`: "Tag by subfolder"'s proposal per folder directly inside | ✅ |
| `folders_tag` | `{ facet, folders: { folder, value }[], keep }` | `BulkTagReport` `{ tagged, items, rules }`. `keep`: as folder rules (source `"folder"`, files added later too), else the user's own tags | ✅ |
| `tag_rules_list` | – | `TagRule[]` `{ id, folder, facet, node, value, items }` | ✅ |
| `tag_rule_remove` | `{ id, keepTags }` | `number` of items that had the rule's tag; `keepTags` makes them the user's own | ✅ |

`facet_counts` ("Browse by") counts the items `query` lists (`list`, `place`, `search` and its `tags`
filters; `duplicates`/`missing` as the core defines them), except that a group's own selected values
are left out for that group's counts, so its other values show what adding them (OR) would give. Only
groups with values are returned; `limit` (default 8, at most 500) values per group, most items first,
selected values always included; `total` is the number of distinct values. Keys: `t:<tag id>`,
`d:<decade>` (`"d:1990"`, name `"1990s"`, from the release year), `f:<type>` (group `"filetype"`,
label `"File type"`, name `"PDF"`: items with a file of that type, the `formats` rule above; returned
only when the list has two types or more, or one is selected; not in `facets_list`, never a folder
level), `s:unmarked` / `s:reading` / `s:read` (group `"status"`, listed first; the UI puts the names in
words, "Watched" for videos). `tag_values.search` matches word
starts of names and aliases (`"sci"` finds Science Fiction). `ItemQuery.folder` / `InsideQuery.folder` (`"D&D/5e"`) list only items with a file under that folder.
Writes (`facet_add` … `tags_remove_source`, `items_tag_*`, `folders_tag`, `tag_rule_remove`)
are refused while a scan, look-up run or organize is going on, like other changes. Errors are plain
sentences ("'nope' is not a tag group of this library.", "Type a name for the tag.").

## Ontology

| Command | Args | Returns | |
|---|---|---|---|
| `ontology_tree` | – | `OntologyTree` | ✅ |
| `node_create` | `{ type: string, name: string }` | `OntologyNode` (status `confirmed`; an existing value of that type with that name/alias is returned instead) | ✅ |
| `node_confirm` | `{ id: number }` | `null` (the value is confirmed) | ✅ |
| `node_rename` | `{ id: number, name: string }` | `null` (also confirms; old name becomes an alias; fails if another value of the type has that name → merge instead) | ✅ |
| `node_merge` | `{ id: number, intoId: number }` | `null` (items, suggestions, tags and folder rules move to `intoId`, `id`'s name becomes an alias, `intoId` is confirmed; same type only) | ✅ |
| `node_reject` | `{ id: number }` | `null` (the value is removed; accepted items and suggestions using it go back to `inbox`; refused while filed items use it; the name is not proposed again for its type) | ✅ |

```jsonc
// OntologyTree — flat list of tree rows, the UI builds the tree. Values are flat (design §4.3); the
// tree is the places items share, so one value can be a row under several parents.
{ "types": [ { "id": "publisher", "label": "Publisher", "hierarchical": true },
             { "id": "genre", "label": "Genre", "hierarchical": false } ],   // hierarchical types in level order
  "nodes": [ { "id": 1, "type": "publisher", "name": "Image",
               "path": [1],                  // the row's values from the root, this one last: its key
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
| `proposal_accept` | `{ ids: number[], place: number[] \| null, teach?: string[] }` | `number` (items placed) | ✅ |
| `proposal_accept_all` | `{ minConfidence: number \| null }` (default 0.8 = "Sure") | `number` (items accepted; never an incomplete one, whose `missing` is set, at any threshold) | ✅ |
| `proposal_reject` | `{ ids: number[] }` | `number` (items go back to `inbox`; the rejected path is remembered) | ✅ |
| `item_assign_path` | `{ uid: string, names: string[], teach?: string[] }` | `number[]` (the place's values) — place any item under a path of names, creating missing values (confirmed) | ✅ |
| `items_unplace` | `{ uids: string[] }` | `null` — take back placements not organized yet (status `accepted`; the "Undo" after placing): the items are undecided again and get a suggestion (one matched automatically: not the same one again); places created for it stay | ✅ |
| `items_forget_missing` | `{ uids?: string[] }` (omitted: every item with a missing file, "Remove all") | `ForgetReport` `{ items, files }` — "Remove from library": forget the missing files of these items and delete the items left without a file (reading progress, tags and suggestion go too); nothing on disk changes, a file that comes back is a new item. Refused while an organize was interrupted | ✅ |
| `assistant_status` | – | `AssistantStatus` `{ allowed, progress: { items, done, queued }, command, args }` — Settings › Assistant: whether the assistant may read the files on this computer, how far it got, and the executable + arguments an MCP client starts (`mcp`: one server for every library; design §7.5) | ✅ |
| `assistant_clients` | – | `McpClient[]` `{ id: "claude-desktop" \| "claude-code" \| "codex" \| "cursor" \| "vs-code", name, found, connection: "no" \| "yes" \| "outdated", then }` — the MCP apps, those found on this computer first, and whether each starts Archivist | ✅ |
| `assistant_connect` | `{ client: McpClientId }` | `ClientConnected` `{ message, clients }` — set an app up to start Archivist (its settings file, keeping a copy, or Claude Code's command line); rejects with a sentence saying why not and what to do instead | ✅ |
| `assistant_allow` | `{ allow: boolean }` | `AssistantStatus` — let the assistant read the open library's files on this computer, or not | ✅ |
| `assistant_reset` | – | `number` (tags removed) — forget every answer of the assistant: its tags go as the user's removals, every item is pending again | ✅ |
| `menu_set_recent_documents` | `{ items: { uid, title }[] }` | `null` — fill File › Open Recent Document (first 10); choosing one emits `menu://open-document` with its uid | ✅ |

Event `library://suggested` `{ session }`: the suggestions followed the last placements. Placing items (`proposal_accept`, `proposal_accept_all`, `item_assign_path`, `attachment_decide`) answers at once; suggesting again for the undecided items runs 1.5 s after the last one, in the background, and gives way to every other command.

Event `assistant://imported` `{ session, applied, failed: string[] }`: the app applied answers the assistant queued (every 3 s while the library is open and idle); the lists and Details follow, failures are said once.
| `attachment_decide` | `{ hash: string, keep: boolean }` (from `Proposals.attachments`) | `string` (uid of the item the file belongs to now) — `keep`: an `added` file stays in its item, an `offered` one is joined to it; otherwise the file becomes (or stays) an item of its own, grouped by hand so analysis leaves it alone | ✅ |

Proposal ids are item ids (one pending suggestion per item). `proposal_accept` with `place: null`
accepts each item's suggestion (its place values and fields, e.g. the cleaned-up title and volume) and
confirms the proposed values. With `place` (a tree row's `path`) it is a user correction: the item gets
those values with the suggested fields and a `user` signal is recorded. The correction applies to those
items only, unless `teach` names extracted values (from `ItemProposal.teach`) the user ticked in
"Always file “<value>” under <place>": those become another name of the chosen place. Either way the item's status becomes `"accepted"`; it does
**not** move files, that is `plan_*`. Ids without a pending suggestion (already reviewed) are
skipped; suggestions without any path are only accepted with a `place`.

**Late files** (`Proposals.attachments`, `AttachmentProposal` `{ hash, path, state, role, itemUid,
itemTitle, fileItemUid }`): files that turned up next to an item already decided. `state: "added"`:
the item was grouped automatically, so analysis joined the file and review offers an undo.
`state: "offered"`: the item was grouped by hand, so the file stays its own item (`fileItemUid`)
until the user adds it. Review shows them in an "Added files" tab; `attachment_decide` settles one.

**Siblings follow.** After `proposal_accept`, `proposal_accept_all`, `item_assign_path` and
`items_unplace` placed anything, the core suggests again for every undecided item from the stored
signals (`Library::refresh_suggestions`, no file is read), so the next `proposals_list` already
shows "Black Cloak v02" under the "Image › Black Cloak" the user just created for v01. The UI
refreshes the review queue after every change anyway.

**A place without its top level.** When a required upper level is unknown (a comic series with no
publisher anywhere: `The Invisibles v1 001.cbr`), the suggestion has no path (`suggestion: []`, the
item stays Unsorted) but its `signals` still carry what was found for the deeper levels
(`{ key: "series", value: "The Invisibles" }`). The review card then asks only for the missing
level ("Choose a publisher"), and the picker creates `[publisher, "The Invisibles"]`; the other
issues follow. `missing` names the first required level without a place (`"publisher"`; also set
when a place stops early, `D&D › 5e` without a category); such items are never `confident`, never
"look right" and never accepted in bulk. `confident` is the core's verdict (complete and ≥ 0.8):
the review summary counts and "Accept N" use it, not `confidence` alone. A look-up's publisher fills
the level when folders and file names name none (`Fishflies/` + ComicVine → `Image › Fishflies`).

```jsonc
// Proposals
{ "items": [ { "id": 17, "item": ItemSummary,      // with the suggested title, fields and path
               "confidence": 0.93,
               "confident": true,                    // complete and sure: what "Accept N" takes
               "missing": null | "publisher",        // first required level without a place
               "suggestion": [ { "id": 1, "type": "system", "name": "D&D", "isNew": false }, … ],  // may be []
               "signals": Signal[],                   // clues with `text`, strongest first
               "fileName": "PHB.pdf",
               "teach": [ { "level": "series", "value": "Marvel Masterworks" } ] } ],  // values a correction may teach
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
| `plan_build` | – | `PlanPreview` (remembered for `plan_apply`) | ✅ |
| `plan_apply` | `{ planId: string, exclude: string[] }` (item uids to leave out) | `FilingResult` (resolves when finished) | ✅ |
| `plan_undo` | `{ historyId: string }` | `FilingResult` | ✅ |
| `plan_cancel` | – | `null` — stops the running apply/undo after the current file | ✅ |
| `history_list` | – | `HistoryEntry[]`, newest first | ✅ |
| `journal_pending` | – | `HistoryEntry[]` — interrupted runs (offer on open) | ✅ |
| `journal_resume` | `{ id: string }` | `FilingResult` — finish an interrupted run | ✅ |
| `journal_rollback` | `{ id: string }` | `FilingResult` — put back what an interrupted run did | ✅ |
| `journal_adopt` | `{ id: string }` | `null` — take over an interrupted run another computer (or an older version) started. `journal_resume` / `journal_rollback` refuse such a run with "This organize was started on <host>. Finish it here?"; the UI asks exactly that and, on yes, adopts and tries again | ✅ |
| `journal_strays` | – | `string[]` — copies of Organize records under another name (a sync service's conflict copies), ignored; History mentions them quietly. Empty while the library is busy | ✅ |
| `leftovers_find` | – | `Leftovers` `{ folders, kept }` — folders Organize left behind that can go, and those that hold something else. Refused while the library is busy or an organize was interrupted | ✅ |
| `leftovers_preview` | `{ path }` | `LeftoverPreview` — `text` (first 64 KB), `image` (a `data:` URL) or `none`, for a file of the last `leftovers_find`; never downloads | ✅ |
| `leftovers_clean` | `{ folders: string[], files: string[] }` | `LeftoversReport` `{ folders, files, bytes, stopped, skipped }` — move folders of the last `leftovers_find`, and single files of its `kept` folders, to the Recycle Bin; what changed since, or would be deleted for good instead, stays (`skipped`). Event **`leftovers://progress`** `{ done, total }`; `plan_cancel` stops it | ✅ |

```jsonc
// PlanPreview
{ "id": "20261121-…", "mode": "move" | "catalog-only",
  "groups": [ { "folder": "Image/Saga", "new": false,          // moves grouped by destination folder, sorted
                "moves": [ { "itemUid": "…", "title": "Saga v07", "from": "Downloads/x.cbz", "to": "Image/Saga/Saga v07.cbz", "size": 123 } ] } ],
  "moveCount": 132, "bytes": 123456, "newFolders": 14,
  "ready": 120,                                                // items organizing would file
  "collisions": [ { "target": "…", "titles": ["…"], "reason": "A file with this name is already there." } ],  // left out
  "duplicates": [ { "itemUid": "…", "title": "…", "path": "Downloads/copy.cbz", "reason": "" } ],  // extra copies stay (D4)
  "skipped": [ { "itemUid": "…", "title": "…", "path": "…" | null, "reason": "The file can't be found." } ] }
  // reasons include "Online only. Make it available offline to organize it." (cloud files)

// HistoryEntry
{ "id": "…", "appliedAt": "ISO", "moves": 132, "failed": 0, "items": 120,
  "status": "applied" | "partial" | "undone" | "interrupted",
  "interrupted": "organize" | "undo" | null, "catalogOnly": false,
  "summary": "Moved 132 files into 14 folders" }

// FilingResult
{ "entry": HistoryEntry, "moved": 132, "restored": 0,
  "failed": [ { "path": "…", "message": "…" } ], "cancelled": false }
```

Event **`plan://progress`**, payload `PlanProgress` (at most ~10/s, one terminal event per run):

```jsonc
{ "planId": "…" /* or the history id */, "done": 45, "total": 132, "current": "Image/Saga/…" | null,
  "phase": "applying" | "undoing" | "resuming" | "rolling-back" | "done" | "cancelled" | "error", "error": "…" }
```

Rules: `plan_build` and `plan_apply` are refused while a scan runs ("You can organize as soon as it's
done") and while a run is interrupted. **Interrupted.** While a run is interrupted the core refuses
scans, `item_assign_path`, new plans and undos (`Error::OrganizePending`); the shell answers all of
them with "An earlier organize was interrupted. Finish it or put everything back first (you'll find it
in History)." The frontend recognizes that message (`isInterrupted` in `src/api/index.ts`, for
command errors and `scan://progress` errors alike) and reopens the interrupted-organize prompt
(finish / put everything back). A plan is used once and goes stale with any change
(review, settings, scan): `plan_apply` then answers "This preview is out of date. Please review it
again." While a run is going on, review/ontology writes, scans, settings, close/open/create are
refused with "Archivist is organizing your files right now…". A cancelled or crashed run stays
`interrupted` until resumed or rolled back. Journals are read from disk (`history_at`, no library lock), so
`history_list` answers during a scan. `toOrganize` (stats) = filed items whose files are no longer at their
template path (0 in catalog-only mode).

## Settings

| Command | Args | Returns | |
|---|---|---|---|
| `settings_get` | – | `LibrarySettings` | ✅ |
| `settings_save` | `{ settings: LibrarySettings }` | `LibraryInfo` (updated) | ✅ |

```jsonc
// LibrarySettings (mirrors library.toml)
{ "name": "My Comics", "kind": "comics",
  "levels": ["publisher", "series"],      // folder levels, outermost first
  "tagLevels": [],                        // levels that are tag groups, e.g. ["universe"]
  "template": "{publisher}/{series}/{series} v{volume:02}.{ext}",
  "fallback": "_Unsorted/{original_path}",
  "types": ["Core rules", "Adventure", "Map"], // the library's item types (closed list, design §4.2)
  "hiddenTypes": ["Map"],                 // left out of the lists unless shown
  "filingMode": "move" | "catalog-only",
  "ignore": ["**/Scans in progress/**"],
  "watch": true,                         // scan by itself when files change ([scan] watch)
  "keptFolders": ["Maps"] }               // folders left as they are ([[organize.folder]] keep):
                                          // their items get no place (status "kept"), never move
```

Secrets (API keys) are never part of this payload; they live in the OS keychain.

A tag group in `tagLevels` makes folders from each item's primary tag of that group (the strongest
source, then the first added; design §8.1); items without one skip that folder (the level is always
optional; the app writes it as `{universe?}`). Places (review, the tree) use only the other levels, so
changing tag levels never changes where items are placed, only where Organize moves their files.

`settings_save` validates (non-empty name, lowercase level ids, `tagLevels` among the levels and
existing tag groups, at least one level that is not a tag group, valid templates and ignore globs,
known filing mode) and applies the settings to the open library through `Library::save_config`
(atomic, keeps unknown sections and comments; no reopen). It is refused while a scan or organize
runs. `kind` is not changed. Tag providers ("look-ups") are not part of this payload: they have
their own commands below, because each one also needs this computer's permission (decision D1).

| `backups_list` | – | `BackupRef[]` `{ id, createdAt, size }`, newest first | ✅ |
|---|---|---|---|
| `backup_restore` | `{ id: string }` | `{ outcome: OpenOutcome, error: string \| null }` — closes the library, restores the snapshot, reopens (a new session). Once closed it never fails: `outcome` says whether the library is open again or `closed`, `error` why the restore didn't work (the library is then as it was) | ✅ |

## Look-ups (tag providers, M7)

The UI calls tag providers **look-ups** ("Ask Open Library about 34 items"). Definitions live in
`library.toml` (`[providers]`, design §7); a look-up runs only after *this computer* allowed it for
exactly that definition (review D1). `[providers] enabled` is the order and an intent, never
permission.

Look-up tags (characters, story arcs, credits, genres…) are labelled `provider:<id>`; Settings ›
Look-ups offers "Remove all tags from ComicVine" per library through `tags_remove_source` (see Tags),
with the count from `tag_source_counts`.

| Command | Args | Returns | |
|---|---|---|---|
| `providers_list` | – | `Lookups` | ✅ |
| `provider_allow` | `{ id: string, configHash: string }` (the hash the user was shown) | `Lookups` — first asks the user in a **native dialog** whose text the app builds from the definition (review P4: the page alone cannot allow anything); on "Allow" it is allowed and added to `enabled`, on "Cancel" the list comes back unchanged; refused when the definition changed meanwhile | ✅ |
| `provider_revoke` | `{ id: string }` | `Lookups` — "Stop allowing" | ✅ |
| `provider_set_key` | `{ id: string, keyFor: string, key: string }` | `Lookups` — an API key (AI models, ComicVine) or a Metron API token, trimmed, saved in the system keychain for that whole address (`Lookup.keyFor`: origin and path, review P5); refused when `keyFor` is no longer the look-up's, for plain `http://` to another computer, for look-ups without a credential, and for a Metron token containing `:` | ✅ |
| `provider_set_login` | `{ id: string, keyFor: string, user: string, password: string }` | `Lookups` — Metron's user name and password (one keychain secret for that address, sent only there as HTTP Basic auth); `user` is trimmed and may not be empty or contain `:`, an empty password is refused (a trailing line break from pasting is dropped, spaces are kept) | ✅ |
| `provider_clear_key` | `{ id: string, keyFor: string }` | `Lookups` — removes the saved key, token or login | ✅ |
| `open_service_page` | `{ page: "metron-signup" \| "comicvine-api" \| "tmdb-api" \| "openai-keys" \| "claude-keys" \| "gemini-keys" \| "openrouter-keys" }` | `null` — opens https://metron.cloud/accounts/signup/, https://comicvine.gamespot.com/api/ https://www.themoviedb.org/settings/api or an AI service's API key page in the system browser (by name; the webview never passes a URL) | ✅ |
| `provider_add` | `{ draft: LookupDraft }` | `{ id: string, list: Lookups }` — written to `library.toml` (enabled, **not** allowed) | ✅ |
| `provider_models` | `{ service: "openai" \| "claude" \| "gemini" \| "openrouter" \| "ollama" \| "lmstudio", key: string }` | `AiModel[]` (`{ id, name: string \| null }`) — the text models that service offers, for a key just typed or (empty) the one saved for its address. The service is named, never a URL, so the page can't make requests elsewhere; nothing is saved, and only the key is sent | ✅ |
| `provider_remove` | `{ id: string }` | `Lookups` — removed from `library.toml`, permission withdrawn | ✅ |
| `providers_set_auto` | `{ auto: boolean }` | `Lookups` — "Ask automatically after each scan": sets `[providers] auto` and this computer's consent together (review P8: a synced `library.toml` alone never turns it on; `Lookups.auto` is true only with both) | ✅ |
| `providers_run` | `{ scope: { kind: "inbox" } \| { kind: "items", uids: string[] } \| { kind: "all" } }` | `null` (returns immediately; runs in the background) | ✅ |
| `providers_cancel` | – | `null` — stops after the current file | ✅ |
| `providers_status` | – | `LookupProgress \| null` — the running look-up's latest progress | ✅ |

```jsonc
// Lookups
{ "lookups": Lookup[], "auto": false,
  "busy": false }   // true while a look-up run is going on: changes are refused until it's done

// Lookup
{ "id": "ai-model", "kind": "llm" | "openlibrary" | "metron" | "comicvine" | "tmdb" | "command" | "invalid",
  "name": "Your AI model",            // in sentences: "Open Library", "Metron", "ComicVine", "AI model “x”" when there are several, "Your script “id”"
  "title": "Your AI model",           // the row's heading: "Comic details from Metron", "Book details from Open Library", else the name
  "status": "not-allowed" | "allowed" | "changed" | "problem", "problem": null | "…",
  "summary": "Sends file names and the first 4,000 characters of text to http://localhost:11434 (on this computer).",
  "sends": ["The file name and its path inside the library", "…"],   // shown before allowing
  "runs": "python tools/tag.py" | null,  // command look-ups (run in the library folder)
  "address": "http://localhost:11434/v1" | null, "origin": "http://localhost:11434" | null, "local": true,
  "model": "qwen2.5:14b" | null,
  "credential": "none" | "api-key" | "login",   // login: Metron (an API token works too)
  "credentialRequired": false,          // Metron, ComicVine: runs only once it is saved
  "account": "martin" | null,           // Metron: the saved user name (never the password)
  "hasCredential": false,               // a key / login is saved; the secret itself never leaves Rust
  "enabled": true, "ready": false,      // ready = allowed + enabled + required credential saved: it runs when asked
  "configHash": "…" }

// LookupDraft (command look-ups are added by editing library.toml)
{ "kind": "llm", "address": "http://localhost:11434/v1", "model": "qwen2.5:14b", "textChars": 0 | 4000 | 12000 }
{ "kind": "openlibrary" } | { "kind": "metron" } | { "kind": "comicvine" } | { "kind": "tmdb" }
```

Comics libraries list Metron and ComicVine from the start (enabled, not allowed, no
credential). The `summary` and `sends` of the comic look-ups are the core's ("Sends series name,
issue number, year and publisher to metron.cloud (needs your Metron login)."). The UI shows one
next step per look-up, in this order: a problem with the definition → "Needs your Metron login" /
"Needs your ComicVine API key" (`credentialRequired && !hasCredential`) → "Not allowed on this
computer" / "Changed since you allowed it" → "Allowed" (`nextStep` in `src/lib/lookups.ts`). A
credential dialog shows `origin` and passes it back, so a login is only saved for the address the
user saw (a library may point a comic look-up at another address; the dialog then warns).

Event **`providers://progress`**, payload `LookupProgress` (at most ~10/s, one terminal event per run):

```jsonc
{ "phase": "asking" | "covers" | "analyzing" | "done" | "cancelled" | "error",
  "lookup": "Open Library" | null,      // while asking or getting covers ("covers": every question is answered, the rest of the covers are still coming)
  "done": 12, "total": 34, "currentPath": "…" | null,
  "automatic": false,                   // started by itself after a scan ([providers] auto)
  "result": { "items": 34, "answered": 21 /* items a look-up had an answer for, cached ones included */,
              "touched": 21 /* items with new suggestions */, "failed": 3, "reused": 0, "asked": 34,
              "covers": 2 /* online covers downloaded for items without one of their own */,
              "askedLookups": ["Open Library"], "notAllowed": ["Your script “tagger”"],
              "missingCredential": [ { "id": "metron", "lookup": "Metron", "credential": "login" | "api-key" } ],  // allowed, but skipped: no login / key
              "failures": [ { "lookup": "…", "path": "…", "message": "…" } ] },   // on done / cancelled (first 20 failures)
  "error": "…" }                        // only on error
```

Listing and changing look-ups needs no library lock (the core's `providers::*_at` functions and
`[providers]` writer take the library root and id), so `providers_list` is always current and
`provider_allow` / `provider_revoke` / keys / add / remove / auto work during scans and organize runs;
only a running look-up blocks changes. The result banner says "Found suggestions for `answered` of
`items` items" (a repeat run whose answers come from the cache still reports them).

Rules: `providers_run` is refused while a scan runs ("You can ask as soon as it's done"), while
organizing, and when no look-up is ready: "No look-up is allowed on this computer yet. You can allow
one in Settings › Look-ups.", or, when the allowed ones all lack their login or key, "The allowed
look-ups still need your login or API key. You can add it in Settings › Look-ups."; during a run it is a no-op. The run holds the library: review/ontology
writes, settings, scans and organize are refused with "Archivist is checking your items with a
look-up. You can do this as soon as it's done." Afterwards analysis runs again, so answers reach the
suggestions (never a direct assignment); the UI refreshes on the terminal event. After a successful
scan, when `[providers] auto = true` and a look-up is allowed, the scan thread starts a run over the
inbox (`automatic: true`) before the scan counts as finished. Closing or switching libraries cancels a
run quietly. Look-up answers show in "Why here?" as plain clues ("Open Library says the series is
“Discworld”", "Metron says it’s “Batman” from DC", "ComicVine matched issue #12 of “Saga”
(2012) from Image" — the publisher it tagged, else the parent it named with the series; the "matched" form only when the suggestion has `series_year`, which only a comic look-up
sets for a matched issue or volume; "Your AI model suggested “Pathfinder › 2e”"), `source`
`provider:<id>`.

`library.toml` edits go through the core's `[providers]` writer (`providers::{add, remove,
set_enabled, set_auto}`: `toml_edit`, comments, formatting and unknown keys are kept; written
atomically). The approval store (`provider-approvals.json` in the per-user settings folder) and
keychain are only touched when the library defines look-ups.


## Search inside files (docs/indexing.md §2.1, §4.6, §5.2)

Per library, **on this computer** (`indexing.json` next to the `indexes` folder in the local
app data folder; never `library.toml`). The shell only schedules the core's indexing worker: after
every scan, when turned on, and on opening a library whose first scan is held back. A pass runs on
its own thread at background priority with a read-only library handle and the index lock; it
waits between books while the user paused it and while a scan, Organize or look-up runs, and it
stops when the library is closed or replaced, taken over, or an update is installed.

| Command | Args | Returns | |
|---|---|---|---|
| `index_overview` | – | `IndexOverview` — switch, estimate, progress and notes for the open library | ✅ |
| `index_set_enabled` | `{ on: boolean, delete?: boolean }` | `IndexOverview` — on: also marks the prompt answered and starts a pass; off stops the pass, and with `delete` deletes this library's index (Keep or Delete, §2.1) | ✅ |
| `index_dismiss_prompt` | – | `null` — "Not now": the one-time prompt doesn't come back for this library on this computer | ✅ |
| `index_pause` | `{ paused: boolean }` | `null` — the pass waits before its next book | ✅ |
| `index_status` | – | `IndexProgress \| null` — the running pass's latest progress | ✅ |
| `index_purge_unused` | – | `number` — "Delete unused text now": files whose text went (no location in the library any more), without waiting 30 days; the pass stops for it and goes on afterwards | ✅ |
| `indexes_list` | – | `IndexList` — every search index on this computer, largest first | ✅ |
| `indexes_delete` | `{ folder?: string }` | `IndexDeleted` — one index (`IndexEntry.folder`) or all; indexing is turned off for their libraries; an index in use right now is left (`busy`) | ✅ |
| `index_for_root` | `{ root: string }` (on the recent list) | `IndexEntry \| null` — Welcome: forgetting a library offers to delete its index | ✅ |
| `index_delete_for_root` | `{ root: string }` (on the recent list, not the open library) | `number` — bytes freed | ✅ |

```jsonc
// IndexOverview
{ "enabled": false, "prompt": true, "promptDismissed": false,
  "exists": false,                    // an index exists here (also when off: kept)
  "copyOf": null | "D:\Books",        // a copied library gets its own index (§4.5)
  "estimate": { "files": 312, "pages": 14800, "bytes": 65120000, "minutes": 3, "measured": false },
  "pagesDone": 1240, "pagesTotal": 14800, "filesWaiting": 290,
  "onlineOnlyWaiting": 4, "looksScanned": 2, "bytes": 5000000, "totalBytes": 28400000,
  "noRenderer": false, "paused": false, "progress": IndexProgress | null }

// IndexList / IndexEntry / IndexDeleted
{ "totalBytes": 28400000, "indexes": [{ "folder": "<library id>", "name": "Novels" | null,
  "root": "D:\Libraries\Novels" | null, "rootExists": true, "enabled": true, "bytes": 23400000,
  "lastOpened": "2026-11-17T09:12:00Z" | null, "current": false }] }
{ "deleted": 1, "bytes": 23400000, "busy": 0 }
```

Event **`index://progress`**, payload `IndexProgress` (at most ~4/s; phase changes always):

```jsonc
{ "session": 3,
  "phase": "checking" | "reading" | "paused" | "waiting" | "done" | "error",
  "pagesDone": 1240, "pagesTotal": 14800,   // "Reading the text of your books… 1,240 of 14,800 pages"
  "filesDone": 20, "filesTotal": 312,
  "paused": false,                          // the user's Pause
  "heldBy": null | "scan" | "organize" | "lookups",
  "waiting": 0, "noRenderer": false,        // done: files still waiting; PDFs wait for the PDF helper
  "error": null }
```

`waiting`: another Archivist (the CLI's `archivist index`) holds the index lock; the pass tries
again every 30 seconds without saying more. Indexes of libraries not opened for 90 days are
deleted when the app starts.

## Files

| Command | Args | Returns | |
|---|---|---|---|
| `open_path` | `{ path: string }` (library-relative) | `null` — opens in the default app | ✅ |
| `reveal_path` | `{ path: string }` (library-relative) | `null` — shows in Finder / Explorer | ✅ |

Both refuse paths that escape the library root, point into a `.archivist` folder (any segment, any
case), or are not a catalogued file (exact `Catalog::location_get` lookup). The file is opened by its
on-disk spelling (`LocationInfo.disk_path`), which may differ from the catalog path in Unicode
normalization. The webview has no opener permission; this is done in Rust.

## Cloud files: download / free up space (design §3)

| Command | Args | Returns | |
|---|---|---|---|
| `cloud_plan` | `{ action: "download" \| "free-up", scope: { kind: "items", uids: string[] } \| { kind: "online-only" } }` | `CloudPlan` — what it would do, for the confirmation | ✅ |
| `cloud_start` | same as `cloud_plan` | `null` (returns immediately; runs in the background, then a rescan starts) | ✅ |
| `cloud_cancel` | – | `null` — a download stops after the current piece (that file is made online-only again, finished ones stay); freeing up stops waiting | ✅ |
| `cloud_status` | – | `CloudProgress \| null` — the running request's latest progress | ✅ |

```jsonc
// CloudPlan: only the files the action applies to (online-only ones for a download; files on this
// computer inside a cloud folder that supports it for freeing up)
{ "action": "download", "files": 42, "bytes": 4080218931, "items": 40,
  "freeBytes": 2254857830 | null,     // download: free space on the library's drive
  "inUse": ["Saga v01"], "inUseCount": 1,   // free up: items being read (status "reading", or open in the reader)
  "unsupported": 0,                   // files in a cloud folder that can't be done from here
  "useFinder": false }                // free up on macOS in Dropbox/OneDrive: "Remove Download" in Finder

// Item.cloud (item_get): what Details offers
{ "download": 251658240 | null, "freeUp": null | 251658240, "useFinder": false }
```

Event **`cloud://progress`**, payload `CloudProgress` (a few per second; a finished file always goes
out; one terminal event per request):

```jsonc
{ "action": "download" | "free-up", "phase": "running" | "done" | "cancelled" | "error",
  "filesTotal": 42, "filesDone": 11, "bytesTotal": 4080218931, "bytesDone": 1181116006,
  "waiting": ["<uid>", …],            // items whose files aren't finished yet
  "current": { "uid": "…", "fraction": 0.4 } | null,   // download: the item arriving
  "failed": 0, "failedPaths": [],     // terminal: refused by the system (first 5 paths)
  "notFinished": 0,                   // terminal: the cloud app hasn't got to them yet
  "error": "…" }                      // only on error
```

Rules: one request at a time (a second `cloud_start` is refused: "Archivist is already downloading
files…" / "…freeing up space…"); a request with nothing to do is refused ("These files are already on
this computer." / "There's nothing here to free up."). Requests never take the library lock, so they
run alongside scans, reviews and Organize; the rescan afterwards waits until the library is free.
Closing or switching libraries stops a request quietly. On Windows a download pins the file and reads
it through, freeing up unpins it; on macOS iCloud Drive files are downloaded / evicted through
Foundation and File Provider files (Dropbox, OneDrive) are downloaded by reading them.

## Reader (design §9.1)

| Command | Args | Returns | |
|---|---|---|---|
| `reader_open` | `{ uid: string }` | `ReaderBook` — marks an `unmarked` item `reading` | ✅ |
| `reader_close` | `{ token: string }` | `null` — the token stops working; a PDF's helper stops | ✅ |
| `reader_progress` | `{ token: string, position: ReaderPosition }` | `{ "reading": … }` | ✅ |
| `reader_set_rtl` | `{ token: string, rtl: boolean }` | `null` — kept for the book's series | ✅ |
| `reader_open_content` | `{ session?: number, hash: string, at: ContentAt }` | `ReaderContent` — opens a file *of that content*, not the item's preferred one | ✅ |
| `reader_find` | `{ token: string, page: number, terms: string[] }` | `PageFind` — where the words are on one PDF page | ✅ |
| `reader_find_pages` | `{ token: string, terms: string[], from: number, until: number \| null }` | `FindPages` — the PDF's pages with the words, from page `from` up to `until` (the end when null), for up to 0.15 s; call again from `next` until it is null. The reader's own find (Ctrl+F): no index needed. Empty for other books | ✅ |
| `reader_outline` | `{ token: string }` | `OutlineItem[]` — a PDF's bookmarks `{ title, depth, page }` (`page` null when it points nowhere here); empty for other books | ✅ |
| `search_inside` | `{ session?: number, query: InsideQuery }` | `InsideResults` — pages with the words, grouped by book | ✅ |
| `item_set_reading` | `{ uid: string, reading: "unmarked" \| "reading" \| "read" }` | `{ "reading": … }` | ✅ |
| `item_set_cover` | `{ uid: string, choice: "auto" \| "file" \| "online" }` | `null` (refused while busy) | ✅ |

```jsonc
// ReaderBook
{ "token": "9f0c…(32 hex)", "uid": "itm_…", "kind": "comic" | "image" | "pdf" | "epub",
  "title": "Saga v01", "pages": 180,            // 0 for an EPUB (it paginates itself)
  "sizes": [[595, 842], …],                      // PDF page sizes in points; [] otherwise
  "position": "12" | "epubcfi(/6/4!/4/2/1:0)" | null,   // where the reader left off
  "reading": "reading", "rtl": false,
  "path": "Image/Saga/Saga v01.cbz",             // for "Open in your PDF app" (open_path)
  "lookup": false }                              // true: opened by reader_open_content (below)

// ReaderPosition
{ "position": "12", "page": 12, "pages": 180, "fraction": 0.07, "finished": false }
```

`reader_open` reads the item's preferred readable file (else a main one, else any). Errors are
plain sentences: `"Make it available offline to read it."` (online-only), `"PDF pages can't be shown
on this computer. Open it in your PDF app instead."` (no renderer), `"This PDF is too large to show
here. Open it in your PDF app."` (over the renderer's 4 GiB cap; PDFs over 200 MB open), `"Archivist
can't show this kind of file. Use Open to read it in another app."`, `"This file can't be shown (…)."`.
The reader offers **Open in your PDF app** (`open_path` on the item's preferred PDF from `item_get`)
for the errors that say "Open it in your PDF app".

**Opening a search hit or a citation** (`reader_open_content`, indexing design §6.4): `hash` is the
full content hash (`b3:` + 64 hex; a prefix is refused), `at` where to open. It opens a present
file *of that hash* — a hit in a supplement opens the supplement, not the item's main book — with
the same checks, token and errors as `reader_open`; a stale `session` is refused like every change.

```jsonc
// ContentAt: a physical page index (PDF, comic) or an EPUB spine item and character offset into
// that spine document's text content (text nodes under <body> in document order, script and
// style left out — the text foliate's search walks)
{ "page": 194 } | { "spine": 7, "offset": 1834 }

// ReaderContent
{ "state": "open", "book": ReaderBook,
  "at": { "page": 194 },          // where to show it: the page is clamped to the book's pages
  "newerVersion": false }         // true: the content was replaced at its path and this is the
                                  // newest version that is here ("the page may have moved")
| { "state": "online-only", "uid": "itm_…", "title": "Curse of Strahd" }
                                  // the file is online-only: offer the usual download (consent),
                                  // never download silently

// PageFind (reader_find): matches in reading order; rects are [left, top, right, bottom] as
// fractions (0..1) of the page as it is drawn, from its top-left corner
{ "matches": [{ "term": 0, "rects": [[0.12, 0.10, 0.25, 0.13]] }], "truncated": false }
```

When no file of the hash is here (missing, orphaned, left out by the skip rules) the newest later
version that is here is opened instead (`blobs.supersedes`, followed forward) at the same page
index, with `newerVersion: true`; when none is, the error is `"That file is missing. It is no
longer in the library, or it can't be found."`. An unknown hash is `"That file isn't in this
library."`. Online-only content (the hash's own file, else a newer version's) answers
`online-only` instead of an error so the reader can offer the download.

`reader_find` searches **that page's own text** with PDFium in the book's helper (case-insensitive,
whole words where a term is made of words; at most 16 terms of 100 characters, more are dropped
here; 256 matches and 3 s per page, beyond which `truncated` is set). Books that are not PDFs answer
no matches (EPUBs are searched in the webview with foliate; comics have no text). Nothing found is
not an error: the reader shows the hit's snippet in a small banner instead.

**Pages** are not commands: the webview loads them from the **`archivist-page`** URI scheme,
`convertFileSrc("<token>/<n>", "archivist-page")` → `archivist-page://localhost/<token>%2F<n>`
(Windows: `http://archivist-page.localhost/<token>%2F<n>`). PDFs take `?w=<device pixels>`
(16–4096, JPEG); a page asked for again after it couldn't be shown carries `retry=<n>` (a PDF page the
helper crashed on is then tried once more); a failure answers its reason as plain text; comics and images answer the page's own bytes and type; an EPUB is
never sent whole: `<token>/entries` lists its files (`[{ name, size }]`, JSON) and
`<token>/entry?n=<name, encodeURIComponent>` is one of them (at most 64 MB; `422` when the book has
no such file), for the webview's renderer (`Backend.readerEpubLoader`). Only `GET`,
only from the main window; a token reaches only its own book, and dies with `reader_close`, when
newer books push it out (8 open books, 6 PDFs) and when the library closes. `404` = no such page or
book closed, `500` = the PDF helper crashed or stalled on that page (shown as "This page couldn't be
shown"), `503` = no PDF renderer, `422` = the page can't be read. Responses carry `nosniff`,
`Content-Security-Policy: default-src 'none'; sandbox` and `Access-Control-Allow-Origin: *` (the
token is the secret; nothing but the webview can reach the scheme).

Reading status moves forward by itself only: opening an unmarked item → `reading`, a position with
`finished: true` → `read`; nothing automatic takes `read` back (`item_set_reading` can).
**A book opened by `reader_open_content` is a look-up** (`lookup: true`; indexing design §6.4,
decided by the owner): opening it changes neither the reading status nor the saved position, and
`reader_progress` for its token saves nothing (it answers the status as it is). The reader sends no
progress for it either. Only opening the book normally (`reader_open`) records reading. While a
scan, Organize or look-up holds the library, progress waits in memory and is written when it is
free (at the latest when the library closes); the returned `reading` is what it will be.

### Search inside books (indexing design §2.2, §6)

`search_inside` opens the library and this computer's index read-only and searches **outside the
state lock** (it works while a scan or Organize writes). The filters are the browser's: the smart
list, the place (with everything under it), the tag filters (`f:<type>` is the file type) and a
reading status; the title search is not applied. "More in this book" is the same query with
`itemUid` (and a larger `pagesPerBook`); the reader uses it to move between a book's matching pages.

```jsonc
// InsideQuery (all but text optional)
{ "text": "grapple", "list": "all", "place": [3, 12], "tags": ["t:41", "f:PDF"],
  "reading": "unmarked" | "reading" | "read", "itemUid": "itm_…",
  "books": 50,             // books returned (1–200)
  "pagesPerBook": 3 }      // best pages per book (1–500)

// InsideResults
{ "state": "off" }         // search inside files is off for this library on this computer
| { "state": "results",
    "query": "grapple",     // as understood, corrections applied
    "books": [{ "itemUid": "itm_…", "title": "Player's Handbook",
                "place": ["D&D", "5e", "Core Rules"], "onlineOnly": false,
                "matchedPages": 12, "morePages": true,
                "pages": [{ "citation": { "hash": "b3:…(64 hex)", "page": 196, "label": "195",
                                          "cite": "b3:…#p=196" },
                            "at": { "page": 196 },        // for reader_open_content; an EPUB / text hit:
                                                          // citation.page null, cite "b3:…#spine=4&char=1830",
                                                          // at { "spine": 4, "offset": 1830 } (section start)
                            "heading": "Chapter 9: Combat › Grappling" | null,
                            "snippet": "…a special melee attack, a grapple…",
                            "highlights": [[27, 34]],     // character ranges of matched words
                            "matches": 3,                 // matched words on the page
                            "path": "D&D/5e/Player's Handbook.pdf" | null,
                            "fileType": "PDF", "onlineOnly": false,
                            "copies": 1 }] }],            // >1: the same content at several places
    "moreBooks": false,
    "corrections": [{ "from": "grappel", "to": "grapple" }],
    "searched": 312,        // files the filters allowed
    "indexing": { "indexed": 240, "eligible": 312 } | null }   // still reading: partial results
```

Turned on but nothing indexed yet answers `results` with no books and `indexing` set. A bad reading
status is refused (`"That isn't a reading status."`); an unreadable index is `"The search index
could not be read (…)."`. The CLI's `archivist search --json` and `archivist page --json` give the
same facts (snake_case, plus the score and the stored text's generation).

## Menu events

The native menu emits **`menu://<id>`** (no payload) for: `new-library`, `open-library`,
`close-library`, `delete-library` ("Delete Library…": the UI asks first, then calls `library_delete`), `rescan`, `settings`, `find`, `toggle-inspector`. Library-only items are disabled
while no library is open. The frontend handles them in `src/state/useMenuEvents.ts` via
`Backend.onMenu`.

## Covers (thumbnails)

`ItemSummary.thumb` / `thumbLarge` (in `items_query`, `item_get`, `proposals_list`) are absolute
paths of cached thumbnails (`.archivist/thumbs/<2 hex>/<hash>-256.jpg` / `-512.jpg`), or `null`
when none is cached yet or the file has no readable cover (the UI draws a generated cover).
`src/api/tauri.ts` turns them into asset URLs with `convertFileSrc`; the asset protocol is scoped to
`**/.archivist/thumbs/**` (and the open library's thumbs folder), and the CSP allows `asset:` /
`http://asset.localhost` images. Commands only look the cache up; they never render.

After every finished scan + analysis (and on open when the first scan is held back), a background
thread renders the missing covers with `Thumbs::generate_all`, off the library lock, a few files at
a time. Closing or switching libraries cancels it (no events afterwards).

**Online covers.** A look-up run with Open Library or TMDB downloads a cover (by the edition's cover
id, or the poster the answer names) for items whose file has no readable cover of its own
(`result.covers`), while other items are still being asked about; each one is announced with
`thumbs://ready` as it arrives; it is cached as `<hash>-online-256.jpg` / `-512.jpg`. `thumb` / `thumbLarge` are
the cover the item shows: by default the file's own, else the online one. `item_get` adds
`cover: { file, online, choice: "auto" | "file" | "online", shown: "file" | "online" | null } | null`
(`null`: no file on this computer); Details offers "Use online cover" / "Use the file's cover"
whenever an online cover exists, through `item_set_cover` (kept in the catalog, `items.cover`).

| Event | Payload |
|---|---|
| **`thumbs://ready`** | `{ "items": [ { "uid": "itm_…", "thumb": "/abs/…-256.jpg", "thumbLarge": "/abs/…-512.jpg" \| null } ] }` — batches (~4/s, or every 48 items); the UI swaps covers in without refetching. An empty batch ends a run that made posters of shows: the UI asks for `shows_list` again |
| **`thumbs://progress`** | `{ "done": 40, "total": 1200, "finished": false }` — the last one has `finished: true` (`total` 0 when everything was cached) |

## Updates

| Command | Args | Returns | |
|---|---|---|---|
| `updater_enabled` | – | `boolean` — false in builds without an update key (dev builds); the UI then never checks | ✅ |
| `app_prepare_update` | – | `null` — before installing an update: stops the scan and look-ups and closes the library (on Windows the installer ends the process directly); refused while organizing | ✅ |
| `app_restart` | – | never returns; refused while organizing | ✅ |

The check, download and install use `@tauri-apps/plugin-updater` from `src/api/tauri.ts`
(`updater:default` permission), against GitHub Releases' `latest.json` (see `docs/RELEASING.md`).
The UI checks quietly at most once a day, downloads in the background and then offers "Restart to
update"; Settings has "Check for updates".

## Not commands

- Folder picking is the `folder_pick` command (the dialog plugin has no webview permission).
