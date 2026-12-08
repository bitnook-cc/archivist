//! Catalog schema migrations. Each entry is applied once, in order, inside a
//! transaction; `PRAGMA user_version` records how many have been applied.
//!
//! Never edit a released migration: append a new one instead.

/// All migrations, oldest first. `MIGRATIONS.len()` is the current schema version.
pub const MIGRATIONS: &[&str] = &[V1, V2, V3, V4, V5, V6, V7, V8, V9, V10, V11];

/// Folder levels are fields (design §4.3): an item's publisher, series, author… are
/// references to flat values, stored like tags (`item_tags`, one per level), instead of
/// a place in a tree of nodes (`items.leaf_node`). A suggestion names its values in
/// `suggestion_nodes`. `items.leaf_node` and `suggestions.leaf_node` stay, always NULL
/// (SQLite cannot drop a referencing column). Values under a parent become top-level
/// values afterwards, same-named ones merged (`catalog::flatten_levels`). Sort titles
/// now include the volume (`catalog::display_title`): migrating recomputes them.
const V11: &str = r#"
CREATE TABLE suggestion_nodes (
  item_id INTEGER NOT NULL REFERENCES suggestions ON DELETE CASCADE,
  node_id INTEGER NOT NULL REFERENCES nodes,
  PRIMARY KEY(item_id, node_id)
) WITHOUT ROWID;
CREATE INDEX suggestion_nodes_node ON suggestion_nodes(node_id);

WITH RECURSIVE up(item_id, node_id, depth) AS (
  SELECT id, leaf_node, 0 FROM items WHERE leaf_node IS NOT NULL
  UNION ALL
  SELECT up.item_id, n.parent_id, up.depth + 1 FROM up JOIN nodes n ON n.id = up.node_id
  WHERE n.parent_id IS NOT NULL AND up.depth < 64)
INSERT INTO item_tags(item_id, node_id, source, state, added)
SELECT item_id, node_id, 'user', 'applied', CAST(strftime('%s', 'now') AS INTEGER) FROM up WHERE true
ON CONFLICT(item_id, node_id) DO UPDATE SET source = 'user', state = 'applied';

WITH RECURSIVE up(item_id, node_id, depth) AS (
  SELECT item_id, leaf_node, 0 FROM suggestions WHERE leaf_node IS NOT NULL
  UNION ALL
  SELECT up.item_id, n.parent_id, up.depth + 1 FROM up JOIN nodes n ON n.id = up.node_id
  WHERE n.parent_id IS NOT NULL AND up.depth < 64)
INSERT OR IGNORE INTO suggestion_nodes(item_id, node_id) SELECT item_id, node_id FROM up;

UPDATE items SET leaf_node = NULL WHERE leaf_node IS NOT NULL;
UPDATE suggestions SET leaf_node = NULL WHERE leaf_node IS NOT NULL;
DROP INDEX items_leaf_node;
DROP INDEX suggestions_leaf;

-- What the assistant changed about an item's place (JSON), to put back on reset.
ALTER TABLE assistant_before ADD COLUMN place TEXT;
"#;

/// The assistant's fields go on the item right away (design §7.5): `assistant_before`
/// keeps the item's title and fields from before its first answer, so forgetting the
/// assistant's answers puts them back.
const V10: &str = r#"
CREATE TABLE assistant_before (
  item_id INTEGER PRIMARY KEY REFERENCES items ON DELETE CASCADE,
  title   TEXT NOT NULL,
  fields  TEXT NOT NULL
);
"#;

/// Folder rules (design §4.2, `crate::bulk`): everything under `folder` (a path in the
/// library, `/`-separated, no slashes at the ends) has the tag `node_id`, also files
/// added later. The rule goes with its tag value.
const V9: &str = r#"
CREATE TABLE tag_rules (
  id      INTEGER PRIMARY KEY,
  folder  TEXT NOT NULL,
  node_id INTEGER NOT NULL REFERENCES nodes ON DELETE CASCADE,
  created INTEGER NOT NULL,
  UNIQUE(folder, node_id)
);
CREATE INDEX tag_rules_node ON tag_rules(node_id);
"#;

/// Parts of products (design §6.5): a map, token sheet or handout of a TTRPG product is
/// an item of its own, `part_of` the product's item (set by analysis; dropped with it).
/// `assistant_done`: items the assistant (an MCP client, design §7.5) has looked at, by
/// the content of their main file, with when and what it said.
const V8: &str = r#"
ALTER TABLE items ADD COLUMN part_of INTEGER REFERENCES items ON DELETE SET NULL;
CREATE INDEX items_part_of ON items(part_of) WHERE part_of IS NOT NULL;
CREATE TABLE assistant_done (
  hash   BLOB PRIMARY KEY,
  done   INTEGER NOT NULL,
  answer TEXT NOT NULL
) WITHOUT ROWID;
"#;

/// Online covers (design §3, Thumbnails): which cover an item shows. `NULL` = automatic
/// (the file's own, else an online one), `file` or `online` (`thumbs::CoverChoice`).
const V7: &str = r#"
ALTER TABLE items ADD COLUMN cover TEXT;
"#;

/// Analysis fixes of the second review (renumbered when merged).
///
/// - `node_rejections` follow their parent (review C31): a rejection under a node is
///   deleted with the node, so it cannot attach to a later node that reuses the id;
///   rejections already orphaned are dropped. (`parent_id` 0 means the top level, so
///   this is a trigger rather than a foreign key.)
/// - `attachments`: late files of decided items waiting in review (review C9, see
///   `attach`). `state` is `added` (analysis joined the file to an item grouped
///   automatically; review offers an undo) or `offered` (the item was grouped by hand;
///   review asks before joining). `item_id` is the item it was added to or is offered
///   for, `created` unix seconds.
const V6: &str = r#"
CREATE TABLE attachments (
  hash    BLOB PRIMARY KEY REFERENCES blobs ON DELETE CASCADE,
  item_id INTEGER NOT NULL REFERENCES items ON DELETE CASCADE,
  role    TEXT NOT NULL,
  state   TEXT NOT NULL,
  created INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX attachments_item ON attachments(item_id);
DELETE FROM node_rejections
 WHERE parent_id <> 0 AND parent_id NOT IN (SELECT id FROM nodes);
CREATE TRIGGER nodes_delete_rejections AFTER DELETE ON nodes BEGIN
  DELETE FROM node_rejections WHERE parent_id = OLD.id;
END;
"#;

/// v5: the in-app reader (design §9.1). `reading_progress` is where the reader left
/// off in an item: `position` is a page index (comics, images, PDFs) or an EPUB CFI,
/// `page` / `pages` the page shown and the page count when known, `fraction` 0..1 for
/// the progress bar on covers, `updated` unix seconds. `reading_prefs` keeps reader
/// choices that belong to a group of items, e.g. `rtl:<series key>` = `1` for manga
/// read right to left. `items.reading` (since v1) is `unmarked` | `reading` | `read`.
const V5: &str = r#"
CREATE TABLE reading_progress (
  item_id  INTEGER PRIMARY KEY REFERENCES items ON DELETE CASCADE,
  position TEXT NOT NULL,
  page     INTEGER,
  pages    INTEGER,
  fraction REAL NOT NULL DEFAULT 0,
  updated  INTEGER NOT NULL
);
CREATE TABLE reading_prefs (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
) WITHOUT ROWID;
"#;

/// v4: tags grouped by facet (design §4.2). `item_tags` records where a tag came from
/// (`source`: `comicinfo` | `opf` | `pdfinfo` | `filename` | `provider:<id>` | `user`),
/// whether the user removed it (`state`: `applied` | `removed`; a removed row is a
/// tombstone that keeps re-analysis from adding the tag again) and when it was added
/// (unix seconds; the first applied value of a facet is its primary one). Rows from
/// before v4 were made by the user (merges, joins). `node_types.facet` marks the types
/// that are tag groups, `position` orders them.
const V4: &str = r#"
ALTER TABLE item_tags ADD COLUMN source TEXT NOT NULL DEFAULT 'user';
ALTER TABLE item_tags ADD COLUMN state  TEXT NOT NULL DEFAULT 'applied';
ALTER TABLE item_tags ADD COLUMN added  INTEGER NOT NULL DEFAULT 0;
CREATE INDEX item_tags_source ON item_tags(source, state);
ALTER TABLE node_types ADD COLUMN facet    INTEGER NOT NULL DEFAULT 0;
ALTER TABLE node_types ADD COLUMN position INTEGER NOT NULL DEFAULT 0;
"#;

/// v3: placeholder items (design §4.1). `locations.item_id` links an online-only cloud
/// file that was never read (`hash` NULL, state `pending` or `missing`) to the item
/// that stands for it until its content arrives; it is NULL for every location with a
/// hash. `placeholder_signals` keeps the user's decisions about such an item (its
/// `user` signals: the chosen place, a rejected path) until the content arrives and
/// they move to `signals`.
const V3: &str = r#"
ALTER TABLE locations ADD COLUMN item_id INTEGER REFERENCES items ON DELETE SET NULL;
CREATE INDEX locations_item ON locations(item_id) WHERE item_id IS NOT NULL;
CREATE TABLE placeholder_signals (
  item_id INTEGER NOT NULL REFERENCES items ON DELETE CASCADE,
  key     TEXT NOT NULL,
  value   TEXT NOT NULL
);
CREATE INDEX placeholder_signals_item ON placeholder_signals(item_id);
"#;

/// v2: `suggestions.missing`, the first required level an incomplete suggestion has no
/// value for (NULL = complete). Incomplete suggestions are never bulk-accepted.
const V2: &str = r#"
ALTER TABLE suggestions ADD COLUMN missing TEXT;
"#;

/// v1: the data model of design §4, with analysis (§6.5), filing (§8.1) and the tag
/// provider cache (§7.3).
const V1: &str = r#"
CREATE TABLE meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
) WITHOUT ROWID;

-- Ontology ------------------------------------------------------------
CREATE TABLE node_types (
  id           TEXT PRIMARY KEY,
  label        TEXT NOT NULL,
  parent_type  TEXT REFERENCES node_types,
  hierarchical INTEGER NOT NULL
);
CREATE INDEX node_types_parent ON node_types(parent_type);

CREATE TABLE nodes (
  id        INTEGER PRIMARY KEY,
  type_id   TEXT NOT NULL REFERENCES node_types,
  parent_id INTEGER REFERENCES nodes,
  name      TEXT NOT NULL,
  sort_name TEXT NOT NULL,
  status    TEXT NOT NULL DEFAULT 'confirmed',
  UNIQUE(type_id, parent_id, name)
);
CREATE INDEX nodes_parent ON nodes(parent_id);
-- UNIQUE(type_id, parent_id, name) does not cover top-level nodes (NULL parents are
-- distinct in SQL).
CREATE UNIQUE INDEX nodes_top_unique ON nodes(type_id, name) WHERE parent_id IS NULL;

CREATE TABLE node_aliases (
  node_id INTEGER NOT NULL REFERENCES nodes ON DELETE CASCADE,
  alias   TEXT NOT NULL,
  PRIMARY KEY(alias, node_id)
);
CREATE INDEX node_aliases_node ON node_aliases(node_id);

-- Normalized names the user rejected per node type and parent; analysis never creates
-- them there again. parent_id: the parent node, 0 = top level.
CREATE TABLE node_rejections (
  type_id   TEXT NOT NULL,
  parent_id INTEGER NOT NULL,
  alias     TEXT NOT NULL,
  PRIMARY KEY(type_id, parent_id, alias)
) WITHOUT ROWID;

-- Items -----------------------------------------------------------------
CREATE TABLE items (
  id          INTEGER PRIMARY KEY,
  uid         TEXT NOT NULL UNIQUE,
  title       TEXT NOT NULL,
  leaf_node   INTEGER REFERENCES nodes,
  fields      TEXT NOT NULL DEFAULT '{}',
  reading     TEXT NOT NULL DEFAULT 'unmarked',
  status      TEXT NOT NULL DEFAULT 'inbox',
  -- 'auto': analysis may join this item with others; 'user': grouping was set by hand.
  grouping    TEXT NOT NULL DEFAULT 'auto',
  -- NULL (not assigned) | 'accept' (suggestion accepted) | 'user' (assigned by hand).
  assigned_by TEXT,
  -- Natural sort key of the title, derived in Rust (`catalog::natural_sort_key`).
  sort_title  TEXT NOT NULL DEFAULT ''
);
CREATE INDEX items_leaf_node ON items(leaf_node);
CREATE INDEX items_title ON items(title COLLATE NOCASE, id);
CREATE INDEX items_status_title ON items(status, title COLLATE NOCASE, id);
CREATE INDEX items_sort_title ON items(sort_title, id);

CREATE TABLE item_tags (
  item_id INTEGER NOT NULL REFERENCES items ON DELETE CASCADE,
  node_id INTEGER NOT NULL REFERENCES nodes,
  PRIMARY KEY(item_id, node_id)
);
CREATE INDEX item_tags_node ON item_tags(node_id);

-- Items deleted by joining them into another: their stale uids (UI state) resolve.
CREATE TABLE item_redirects (
  old_uid TEXT PRIMARY KEY,
  new_uid TEXT NOT NULL
) WITHOUT ROWID;
CREATE INDEX item_redirects_new ON item_redirects(new_uid);

-- One pending suggestion per item: where analysis thinks it belongs.
CREATE TABLE suggestions (
  item_id    INTEGER PRIMARY KEY REFERENCES items ON DELETE CASCADE,
  leaf_node  INTEGER REFERENCES nodes ON DELETE SET NULL, -- deepest suggested node; the path is its ancestors
  fields     TEXT NOT NULL DEFAULT '{}',                  -- JSON: title, volume, issue, year, product…
  confidence REAL NOT NULL,                               -- 0..1, overall
  reasons    TEXT NOT NULL DEFAULT '[]',                  -- JSON: [{level, value, source, confidence}]
  created    INTEGER NOT NULL                             -- unix seconds
);
CREATE INDEX suggestions_leaf ON suggestions(leaf_node);
CREATE INDEX suggestions_confidence ON suggestions(confidence DESC, item_id);

-- Content (primary identity) --------------------------------------------
CREATE TABLE blobs (
  hash       BLOB PRIMARY KEY,
  size       INTEGER NOT NULL,
  media_type TEXT NOT NULL,
  item_id    INTEGER REFERENCES items ON DELETE SET NULL,
  role       TEXT NOT NULL DEFAULT 'main',
  preferred  INTEGER NOT NULL DEFAULT 0,
  supersedes BLOB REFERENCES blobs,
  first_seen INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX blobs_item ON blobs(item_id);
CREATE INDEX blobs_supersedes ON blobs(supersedes);
CREATE UNIQUE INDEX blobs_one_preferred ON blobs(item_id) WHERE preferred = 1;

-- Where content lives right now (a cache of the filesystem) -------------
CREATE TABLE locations (
  path      TEXT PRIMARY KEY,
  hash      BLOB REFERENCES blobs,
  size      INTEGER NOT NULL,
  mtime     INTEGER NOT NULL,
  file_key  TEXT,
  state     TEXT NOT NULL DEFAULT 'present',
  -- The path as found on disk when it differs from the NFC `path` (NTFS does not
  -- equate NFC and NFD names, so files must be opened by their on-disk spelling).
  disk_path TEXT
) WITHOUT ROWID;
CREATE INDEX locations_hash ON locations(hash);
CREATE INDEX locations_state ON locations(state);

-- Evidence ----------------------------------------------------------------
CREATE TABLE signals (
  hash       BLOB NOT NULL REFERENCES blobs ON DELETE CASCADE,
  source     TEXT NOT NULL,
  key        TEXT NOT NULL,
  value      TEXT NOT NULL,
  confidence REAL NOT NULL
);
CREATE INDEX signals_hash ON signals(hash);
CREATE INDEX signals_hash_source ON signals(hash, source);

-- Which extractors already ran for a blob. Content-derived signals are extracted once
-- per (hash, version); path/filename signals are recomputed when `path_key` changes.
CREATE TABLE extract_state (
  hash        BLOB PRIMARY KEY REFERENCES blobs ON DELETE CASCADE,
  content_ver INTEGER NOT NULL DEFAULT 0,
  path_key    TEXT
) WITHOUT ROWID;

-- Tag providers (§7.3) ------------------------------------------------------
CREATE TABLE provider_cache (
  hash     BLOB NOT NULL,
  provider TEXT NOT NULL,
  version  TEXT NOT NULL,
  config   TEXT NOT NULL,                     -- hash of the provider's config table
  response TEXT NOT NULL,                     -- TagResponse JSON
  created  INTEGER NOT NULL,
  PRIMARY KEY(hash, provider, version, config)
) WITHOUT ROWID;

-- Search ------------------------------------------------------------------
-- rowid = items.id. title_alt: squashed punctuated title words ("X-Men" → "xmen");
-- nodes_text: names and aliases of the item's hierarchy path. Kept by
-- `catalog::refresh_fts`.
CREATE VIRTUAL TABLE items_fts USING fts5(title, title_alt, path_text, tags_text, nodes_text,
  tokenize = 'unicode61 remove_diacritics 2');
"#;
