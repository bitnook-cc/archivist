//! Catalog schema migrations. Each entry is applied once, in order, inside a
//! transaction; `PRAGMA user_version` records how many have been applied.
//!
//! Never edit a released migration: append a new one instead.

/// All migrations, oldest first. `MIGRATIONS.len()` is the current schema version.
pub const MIGRATIONS: &[&str] = &[V1, V2, V3, V4, V5];

/// v1: the full data model from design §4 plus `provider_cache` (§7.3) and `meta`.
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

CREATE TABLE node_aliases (
  node_id INTEGER NOT NULL REFERENCES nodes ON DELETE CASCADE,
  alias   TEXT NOT NULL,
  PRIMARY KEY(alias, node_id)
);
CREATE INDEX node_aliases_node ON node_aliases(node_id);

-- Items -----------------------------------------------------------------
CREATE TABLE items (
  id        INTEGER PRIMARY KEY,
  uid       TEXT NOT NULL UNIQUE,
  title     TEXT NOT NULL,
  leaf_node INTEGER REFERENCES nodes,
  fields    TEXT NOT NULL DEFAULT '{}',
  reading   TEXT NOT NULL DEFAULT 'unmarked',
  status    TEXT NOT NULL DEFAULT 'inbox'
);
CREATE INDEX items_leaf_node ON items(leaf_node);
CREATE INDEX items_title ON items(title COLLATE NOCASE, id);
CREATE INDEX items_status_title ON items(status, title COLLATE NOCASE, id);

CREATE TABLE item_tags (
  item_id INTEGER NOT NULL REFERENCES items ON DELETE CASCADE,
  node_id INTEGER NOT NULL REFERENCES nodes,
  PRIMARY KEY(item_id, node_id)
);
CREATE INDEX item_tags_node ON item_tags(node_id);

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
  path     TEXT PRIMARY KEY,
  hash     BLOB REFERENCES blobs,
  size     INTEGER NOT NULL,
  mtime    INTEGER NOT NULL,
  file_key TEXT,
  state    TEXT NOT NULL DEFAULT 'present'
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

-- Tag providers (§7.3) ------------------------------------------------------
CREATE TABLE provider_cache (
  hash     BLOB NOT NULL,
  provider TEXT NOT NULL,
  version  TEXT NOT NULL,
  response TEXT NOT NULL,
  created  INTEGER NOT NULL,
  PRIMARY KEY(hash, provider, version)
) WITHOUT ROWID;

-- Search ------------------------------------------------------------------
-- rowid = items.id
CREATE VIRTUAL TABLE items_fts USING fts5(title, path_text, tags_text,
  tokenize = 'unicode61 remove_diacritics 2');
"#;

/// v2 (M2, analysis): suggestions, extraction bookkeeping, rejected node names, and
/// item columns recording how an item was grouped and assigned.
const V2: &str = r#"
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

-- Which extractors already ran for a blob. Content-derived signals are extracted once
-- per (hash, version); path/filename signals are recomputed when `path_key` changes.
CREATE TABLE extract_state (
  hash        BLOB PRIMARY KEY REFERENCES blobs ON DELETE CASCADE,
  content_ver INTEGER NOT NULL DEFAULT 0,
  path_key    TEXT
) WITHOUT ROWID;

-- Normalized names the user rejected per node type; analysis never proposes them again.
CREATE TABLE node_rejections (
  type_id TEXT NOT NULL,
  alias   TEXT NOT NULL,
  PRIMARY KEY(type_id, alias)
) WITHOUT ROWID;

-- 'auto': analysis may join this item with others; 'user': grouping was set by hand.
ALTER TABLE items ADD COLUMN grouping TEXT NOT NULL DEFAULT 'auto';
-- NULL (not assigned) | 'accept' (suggestion accepted) | 'user' (assigned by hand).
ALTER TABLE items ADD COLUMN assigned_by TEXT;
CREATE INDEX signals_hash_source ON signals(hash, source);
"#;

/// v3 (M3, filing + browser queries): a natural sort key for titles and a search column
/// holding squashed title words ("X-Men" → "xmen"). Both are derived in Rust by
/// `catalog::refresh_fts`, which `Catalog::migrate` runs over every item after this.
const V3: &str = r#"
ALTER TABLE items ADD COLUMN sort_title TEXT NOT NULL DEFAULT '';
-- The path as found on disk when it differs from the NFC `path` (NTFS does not equate
-- NFC and NFD names, so files must be opened by their on-disk spelling).
ALTER TABLE locations ADD COLUMN disk_path TEXT;
CREATE INDEX items_sort_title ON items(sort_title, id);

-- Items deleted by joining them into another: stale uids (UI state, sidecars) resolve.
CREATE TABLE item_redirects (
  old_uid TEXT PRIMARY KEY,
  new_uid TEXT NOT NULL
) WITHOUT ROWID;
CREATE INDEX item_redirects_new ON item_redirects(new_uid);

DROP TABLE items_fts;
-- rowid = items.id
CREATE VIRTUAL TABLE items_fts USING fts5(title, title_alt, path_text, tags_text,
  tokenize = 'unicode61 remove_diacritics 2');
"#;

/// v4 (review fixes): rejected node names are scoped by parent (C1), the search table
/// gains the names and aliases of the item's hierarchy path (C8), and `meta` gets a
/// change counter for snapshot bookkeeping (D3, kept by triggers). `Catalog::migrate`
/// re-derives the search rows and the normalized node names (C7) after this.
const V4: &str = r#"
-- parent_id: the parent node; 0 = top level; -1 = any parent (rows from before v4).
CREATE TABLE node_rejections_v4 (
  type_id   TEXT NOT NULL,
  parent_id INTEGER NOT NULL,
  alias     TEXT NOT NULL,
  PRIMARY KEY(type_id, parent_id, alias)
) WITHOUT ROWID;
INSERT INTO node_rejections_v4(type_id, parent_id, alias)
  SELECT type_id, -1, alias FROM node_rejections;
DROP TABLE node_rejections;
ALTER TABLE node_rejections_v4 RENAME TO node_rejections;

DROP TABLE items_fts;
-- rowid = items.id
CREATE VIRTUAL TABLE items_fts USING fts5(title, title_alt, path_text, tags_text, nodes_text,
  tokenize = 'unicode61 remove_diacritics 2');
"#;

/// v5 (M7, tag providers): the provider cache is keyed by the provider's config hash
/// too (review D1), so a changed model, prompt or endpoint never reuses old answers.
/// Rows from before v5 (none were written) keep an empty config hash, which no
/// provider has.
const V5: &str = r#"
CREATE TABLE provider_cache_v5 (
  hash     BLOB NOT NULL,
  provider TEXT NOT NULL,
  version  TEXT NOT NULL,
  config   TEXT NOT NULL,                     -- hash of the provider's config table
  response TEXT NOT NULL,                     -- TagResponse JSON
  created  INTEGER NOT NULL,
  PRIMARY KEY(hash, provider, version, config)
) WITHOUT ROWID;
INSERT INTO provider_cache_v5(hash, provider, version, config, response, created)
  SELECT hash, provider, version, '', response, created FROM provider_cache;
DROP TABLE provider_cache;
ALTER TABLE provider_cache_v5 RENAME TO provider_cache;
"#;
