//! Where a library's search index lives and what it stores (`docs/indexing.md` §4,
//! adapted to the FTS5 decision of §10 Q7).
//!
//! Per library, on this computer, in [`crate::home::index_dir`]
//! (`%LOCALAPPDATA%\Archivist\indexes\<folder>`, the caches folder on macOS):
//! - `text.sqlite3`: the text store and the FTS5 tables ([`SCHEMA`], [`super::fts`]) in
//!   one database, so writing or replacing a document is one transaction;
//! - `owner.json`: the library id and root the folder was built for (§4.5);
//! - `write.lock`: the index lock, an exclusive OS lock held by the one writer (§5.5).
//!
//! `indexing.json`, next to the `indexes` folder, holds the per-computer switch (§2.1).
//!
//! Generations (§4.3, FTS5 form): each extraction of a hash is a new generation
//! (`gens.last + 1`, never reused, also not after a purge). Writing one deletes the old
//! generation's rows and FTS rows and inserts the new ones in the same transaction, so
//! exactly one generation per hash exists at any time and search never sees half a book.

use super::{
    clean,
    engine::{SearchEngine, StoredDoc, UnitData, UnitText, UnitsKey},
    fts::Fts5Engine,
    INDEX_VERSION,
};
use crate::{ContentHash, Error, ReadOnlyLibrary, Result};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    path::{Path, PathBuf},
    time::Duration,
};

/// The database file of an index folder.
pub const DB_FILE: &str = "text.sqlite3";
/// The index's owner record (§4.5).
pub const OWNER_FILE: &str = "owner.json";
/// The index lock (§5.5).
pub const LOCK_FILE: &str = "write.lock";
/// The per-computer switch, next to the `indexes` folder (§2.1).
pub const SWITCH_FILE: &str = "indexing.json";
/// Version of [`SCHEMA`].
const SCHEMA_VERSION: i64 = 1;

/// The text store. FTS tables are created by the engine ([`SearchEngine::create`]).
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
-- One row per hash: its current generation. `id` keys units and FTS rows.
CREATE TABLE IF NOT EXISTS docs (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  hash            BLOB NOT NULL UNIQUE,
  gen             INTEGER NOT NULL,
  kind            TEXT NOT NULL,
  text_version    INTEGER NOT NULL,
  units           INTEGER NOT NULL,
  chars           INTEGER NOT NULL,
  lang            TEXT,
  watermark_lines INTEGER NOT NULL DEFAULT 0,
  needs_ocr       INTEGER NOT NULL DEFAULT 0,
  written_at      INTEGER NOT NULL
);
-- Last generation given to each hash, kept after a purge so numbers are never reused.
CREATE TABLE IF NOT EXISTS gens (hash BLOB PRIMARY KEY, last INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS units (
  doc       INTEGER NOT NULL REFERENCES docs(id) ON DELETE CASCADE,
  n         INTEGER NOT NULL,
  label     TEXT,
  spine     INTEGER,
  char_from INTEGER,
  char_to   INTEGER,
  heading   TEXT,
  chars     INTEGER NOT NULL,
  text      BLOB NOT NULL,
  running   TEXT,
  quality   TEXT NOT NULL DEFAULT 'ok',
  needs_ocr INTEGER NOT NULL DEFAULT 0,
  source    TEXT NOT NULL DEFAULT 'native',
  PRIMARY KEY (doc, n)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS outline (
  doc   INTEGER NOT NULL REFERENCES docs(id) ON DELETE CASCADE,
  pos   INTEGER NOT NULL,
  level INTEGER NOT NULL,
  title TEXT NOT NULL,
  n     INTEGER,
  PRIMARY KEY (doc, pos)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS outcomes (
  hash         BLOB PRIMARY KEY,
  text_version INTEGER NOT NULL,
  result       TEXT NOT NULL,
  error        TEXT,
  at           INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS queue (
  hash       BLOB PRIMARY KEY,
  priority   INTEGER NOT NULL,
  reason     TEXT NOT NULL,
  not_before INTEGER,
  slow       INTEGER NOT NULL DEFAULT 0,
  note       TEXT
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS orphans (hash BLOB PRIMARY KEY, since INTEGER NOT NULL) WITHOUT ROWID;
";

/// Unix seconds now.
pub(crate) fn now() -> i64 {
    crate::journal::unix_now()
}

// ---- Test hooks: simulated crashes around the document transaction ----------------

#[cfg(test)]
thread_local! {
    /// Simulate a crash at this point: `"creating"` (some tables of a new index made), or
    /// in [`write_doc`] `"before_tx"` (text read,
    /// nothing written), `"in_tx"` (rows written, transaction not committed) or
    /// `"after_tx"` (committed).
    pub(crate) static CRASH_AT: std::cell::Cell<Option<&'static str>> =
        const { std::cell::Cell::new(None) };
}

#[allow(clippy::unnecessary_wraps)]
fn crash_point(_point: &'static str) -> Result<()> {
    #[cfg(test)]
    {
        if CRASH_AT.with(|c| c.get()) == Some(_point) {
            CRASH_AT.with(|c| c.set(None));
            return Err(Error::Io(std::io::Error::other("simulated crash")));
        }
    }
    Ok(())
}

// ---- The folder of a library's index (§4.5) ---------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Owner {
    library_id: String,
    root: String,
}

/// A library root as recorded: absolute, resolved, without Windows' `\\?\` prefix.
pub fn normalize_root(root: &Path) -> String {
    let resolved = std::fs::canonicalize(root)
        .or_else(|_| std::path::absolute(root))
        .unwrap_or_else(|_| root.to_owned());
    let text = resolved.to_string_lossy().into_owned();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => rest.to_owned(),
        Some(rest) => format!(r"\\{}", &rest[4..]),
        None => text,
    }
}

fn safe_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn read_owner(folder: &Path) -> Option<Owner> {
    serde_json::from_slice(&std::fs::read(folder.join(OWNER_FILE)).ok()?).ok()
}

fn write_owner(folder: &Path, owner: &Owner) -> Result<()> {
    std::fs::create_dir_all(folder)?;
    let tmp = folder.join(format!("{OWNER_FILE}.tmp"));
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(owner).expect("owner serializes"),
    )?;
    std::fs::rename(&tmp, folder.join(OWNER_FILE))?;
    Ok(())
}

/// `(library id, root)` recorded in the index folder `folder`, if any.
pub(crate) fn read_owner_of(folder: &Path) -> Option<(String, String)> {
    read_owner(folder).map(|o| (o.library_id, o.root))
}

#[cfg(test)]
pub(crate) fn write_owner_of(folder: &Path, library_id: &str, root: &str) -> Result<()> {
    write_owner(
        folder,
        &Owner {
            library_id: library_id.to_owned(),
            root: root.to_owned(),
        },
    )
}

/// Whether the library at `root` has the id `id` (reads `library.toml` only).
fn holds_library(root: &str, id: &str) -> bool {
    crate::library::read_config(Path::new(root)).is_ok_and(|c| c.id == id)
}

/// Where a library's index lives, and whether it is the index of a copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexFolder {
    pub path: PathBuf,
    /// This library is a copy of the library at this root (same id, both present):
    /// it has its own index (§4.5).
    pub copy_of: Option<String>,
}

/// The index folder of the library `library_id` at `root` (§4.5): `<id>` when its
/// `owner.json` names this root, or when the recorded root no longer holds this library
/// (moved or renamed: the record is updated when `write`); `<id>~<8 hex of the root>`
/// when the recorded root still holds a library with this id (a copy). With `write`,
/// the folder and its owner record are created.
pub fn index_folder(library_id: &str, root: &Path, write: bool) -> Result<IndexFolder> {
    let base = crate::home::index_dir()
        .ok_or_else(|| Error::Io(std::io::Error::other("no folder for search indexes")))?;
    let root = normalize_root(root);
    let owner = Owner {
        library_id: library_id.to_owned(),
        root: root.clone(),
    };
    let primary = base.join(safe_id(library_id));
    let mut found = IndexFolder {
        path: primary.clone(),
        copy_of: None,
    };
    match read_owner(&primary) {
        Some(o) if o.root == root => {}
        Some(o) if holds_library(&o.root, library_id) => {
            let tag = &blake3::hash(root.as_bytes()).to_hex()[..8];
            found = IndexFolder {
                path: base.join(format!("{}~{tag}", safe_id(library_id))),
                copy_of: Some(o.root),
            };
            if write && read_owner(&found.path).as_ref() != Some(&owner) {
                write_owner(&found.path, &owner)?;
            }
        }
        _ => {
            if write {
                write_owner(&primary, &owner)?;
            }
        }
    }
    Ok(found)
}

// ---- The per-computer switch (§2.1) ----------------------------------------------

/// The per-computer indexing switch of one library.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Switch {
    /// Indexing is on for this library on this computer.
    pub enabled: bool,
    /// The one-time "also make the text searchable?" prompt was dismissed.
    pub prompt_dismissed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SwitchEntry {
    library_id: String,
    root: String,
    #[serde(flatten)]
    switch: Switch,
}

fn switch_file() -> Option<PathBuf> {
    Some(crate::home::index_dir()?.parent()?.join(SWITCH_FILE))
}

fn read_switches() -> Vec<SwitchEntry> {
    switch_file()
        .and_then(|f| std::fs::read(f).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// The switch of the library `library_id` at `root` on this computer (off unless set).
pub fn switch(library_id: &str, root: &Path) -> Switch {
    let root = normalize_root(root);
    read_switches()
        .into_iter()
        .find(|e| e.library_id == library_id && e.root == root)
        .map(|e| e.switch)
        .unwrap_or_default()
}

/// Set the switch of the library `library_id` at `root` on this computer.
pub fn set_switch(library_id: &str, root: &Path, switch: Switch) -> Result<()> {
    write_switch(library_id, root, Some(switch)).map(|_| ())
}

/// Forget the switch of the library `library_id` at `root` on this computer (the
/// library was deleted): its entry leaves `indexing.json`. Returns whether there was one.
pub fn remove_switch(library_id: &str, root: &Path) -> Result<bool> {
    write_switch(library_id, root, None)
}

/// Replace (`Some`) or remove (`None`) one entry of `indexing.json`; whether an entry
/// was there before.
fn write_switch(library_id: &str, root: &Path, switch: Option<Switch>) -> Result<bool> {
    let file = switch_file()
        .ok_or_else(|| Error::Io(std::io::Error::other("no folder for search indexes")))?;
    let root = normalize_root(root);
    // Read-modify-write: one at a time in this process; a temporary file of its own
    // so a writer in another process never renames ours.
    static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut entries = read_switches();
    let before = entries.len();
    entries.retain(|e| !(e.library_id == library_id && e.root == root));
    let found = entries.len() != before;
    match switch {
        Some(switch) => entries.push(SwitchEntry {
            library_id: library_id.to_owned(),
            root,
            switch,
        }),
        None if !found => return Ok(false),
        None => {}
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(&entries).expect("serializes"),
    )?;
    std::fs::rename(&tmp, &file)?;
    Ok(found)
}

// ---- The store -------------------------------------------------------------------

/// One unit to write ([`TextIndex::write_doc`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct NewUnit {
    pub n: u32,
    pub label: Option<String>,
    pub heading: Option<String>,
    /// Cleaned text (§3.1): stored; indexed without its running heads.
    pub text: String,
    pub needs_ocr: bool,
    pub quality_ok: bool,
    /// Running heads of a page (lines of `text`), left out of the search.
    pub running: Vec<String>,
    /// EPUB / text: spine index and range in that spine document's text content.
    pub spine: Option<u32>,
    pub char_from: Option<u32>,
    pub char_to: Option<u32>,
}

impl NewUnit {
    /// What the engine indexes: the text without its running heads, the heading, and
    /// the weight from the quality.
    fn searchable(&self) -> UnitData {
        UnitData {
            n: self.n,
            text: clean::strip_running(&self.text, &self.running),
            heading: self.heading.clone(),
            weight: weight(self.quality_ok),
        }
    }
}

/// The engine weight of a unit of this quality.
fn weight(quality_ok: bool) -> f64 {
    if quality_ok {
        1.0
    } else {
        clean::POOR_WEIGHT
    }
}

/// The `running` column: running heads one per line, `NULL` when there are none.
fn running_column(running: &[String]) -> Option<String> {
    (!running.is_empty()).then(|| running.join("\n"))
}

/// The `running` column back as lines.
fn running_lines(column: Option<String>) -> Vec<String> {
    column
        .map(|c| c.split('\n').map(str::to_owned).collect())
        .unwrap_or_default()
}

/// One document (a generation of a hash) to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NewDoc {
    pub hash: ContentHash,
    pub kind: &'static str,
    pub text_version: i64,
    pub lang: Option<String>,
    pub watermark_lines: u32,
    pub units: Vec<NewUnit>,
    /// `(level, title, target unit)` in document order.
    pub outline: Vec<(u32, String, Option<u32>)>,
}

/// The current generation of a hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocInfo {
    pub hash: ContentHash,
    pub gen: u32,
    pub kind: String,
    pub text_version: i64,
    pub units: u32,
    pub chars: u64,
    pub written_at: i64,
}

/// One stored unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredUnit {
    pub hash: ContentHash,
    pub gen: u32,
    pub n: u32,
    pub label: Option<String>,
    pub heading: Option<String>,
    /// The stored text (running heads included, watermarks removed).
    pub text: String,
    pub needs_ocr: bool,
    /// `false`: the text layer looks like garbage (`quality = 'poor'`).
    pub quality_ok: bool,
    /// Running heads of the page (left out of the search).
    pub running: Vec<String>,
    /// EPUB / text: spine index and range in that spine document's text content
    /// (UTF-16 units).
    pub spine: Option<u32>,
    pub char_from: Option<u32>,
    pub char_to: Option<u32>,
}

const UNIT_COLUMNS: &str = "d.gen, u.n, u.label, u.heading, u.text, u.needs_ocr, u.quality,
    u.running, u.spine, u.char_from, u.char_to";

fn stored_unit(hash: &ContentHash, r: &rusqlite::Row<'_>) -> Result<StoredUnit> {
    let bytes: Vec<u8> = r.get(4)?;
    Ok(StoredUnit {
        hash: *hash,
        gen: r.get(0)?,
        n: r.get(1)?,
        label: r.get(2)?,
        heading: r.get(3)?,
        text: decompress(&bytes)?,
        needs_ocr: r.get(5)?,
        quality_ok: r.get::<_, String>(6)? != "poor",
        running: running_lines(r.get(7)?),
        spine: r.get(8)?,
        char_from: r.get(9)?,
        char_to: r.get(10)?,
    })
}

/// A library's search index: the text store and its engine (FTS5). Opened for
/// writing ([`TextIndex::open_writer`], holds the index lock) or reading
/// ([`TextIndex::open_reader`], no lock; any number, in any process).
pub struct TextIndex {
    conn: Connection,
    folder: IndexFolder,
    engine: Fts5Engine,
    _lock: Option<File>,
}

impl std::fmt::Debug for TextIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextIndex")
            .field("folder", &self.folder)
            .field("writer", &self._lock.is_some())
            .finish()
    }
}

fn pragmas(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(10))?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON; PRAGMA temp_store = MEMORY; PRAGMA cache_size = -32768;",
    )?;
    Ok(())
}

pub(crate) fn compress(text: &str) -> Result<Vec<u8>> {
    Ok(zstd::bulk::compress(text.as_bytes(), 3)?)
}

pub(crate) fn decompress(bytes: &[u8]) -> Result<String> {
    let raw = zstd::stream::decode_all(bytes)?;
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

impl TextIndex {
    /// Open the index of `library` for writing: take the index lock (fails with
    /// [`Error::IndexBusy`] while another process writes it), create the folder and the
    /// database as needed, and rebuild the engine from stored text when its
    /// `INDEX_VERSION` is older (no file is read).
    pub fn open_writer(library: &ReadOnlyLibrary) -> Result<TextIndex> {
        let folder = index_folder(library.id(), library.root(), true)?;
        Self::open_writer_at(folder, library.id())
    }

    pub(crate) fn open_writer_at(folder: IndexFolder, library_id: &str) -> Result<TextIndex> {
        std::fs::create_dir_all(&folder.path)?;
        let lock_path = folder.path.join(LOCK_FILE);
        let lock = crate::lock::try_lock_file(&lock_path)?.ok_or(Error::IndexBusy(lock_path))?;
        let conn = Connection::open(folder.path.join(DB_FILE))?;
        pragmas(&conn)?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        let engine = Fts5Engine;
        // All tables at once: a reader looking meanwhile sees no index or a whole one.
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(SCHEMA)?;
        crash_point("creating")?;
        engine.create(&tx)?;
        tx.commit()?;
        let index = TextIndex {
            conn,
            folder,
            engine,
            _lock: Some(lock),
        };
        match index.meta("library_id")? {
            Some(id) if id != library_id => {
                return Err(Error::Conflict(format!(
                    "the search index in {} belongs to another library",
                    index.folder.path.display()
                )))
            }
            Some(_) => {}
            None => index.set_meta("library_id", library_id)?,
        }
        index.set_meta("schema", &SCHEMA_VERSION.to_string())?;
        let built: Option<i64> = index.meta("index_version")?.and_then(|v| v.parse().ok());
        if built != Some(INDEX_VERSION) {
            index.rebuild_engine()?;
        }
        Ok(index)
    }

    /// Open the index of `library` for searching (read-only, no lock). `None` when this
    /// computer has no index for it yet.
    pub fn open_reader(library: &ReadOnlyLibrary) -> Result<Option<TextIndex>> {
        let folder = index_folder(library.id(), library.root(), false)?;
        Self::open_reader_at(folder)
    }

    pub(crate) fn open_reader_at(folder: IndexFolder) -> Result<Option<TextIndex>> {
        let path = folder.path.join(DB_FILE);
        if !path.is_file() {
            return Ok(None);
        }
        let conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        pragmas(&conn)?;
        // A writer that is creating the database right now has not made its tables yet:
        // no index so far, for a reader.
        let ready: bool = conn.query_row(
            "SELECT count(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'docs'",
            [],
            |r| r.get(0),
        )?;
        if !ready {
            return Ok(None);
        }
        Ok(Some(TextIndex {
            conn,
            folder,
            engine: Fts5Engine,
            _lock: None,
        }))
    }

    /// The index folder.
    pub fn folder(&self) -> &IndexFolder {
        &self.folder
    }

    /// The search engine.
    pub fn engine(&self) -> &dyn SearchEngine {
        &self.engine
    }

    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    pub(crate) fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    pub(crate) fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .prepare_cached("SELECT value FROM meta WHERE key = ?1")?
            .query_row([key], |r| r.get(0))
            .optional()?)
    }

    pub(crate) fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn
            .prepare_cached(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )?
            .execute([key, value])?;
        Ok(())
    }

    /// Rebuild the engine from the stored text of every document (one transaction).
    pub(crate) fn rebuild_engine(&self) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let docs: Vec<(i64, ContentHash, u32)> = tx
            .prepare("SELECT id, hash, gen FROM docs ORDER BY id")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut docs = docs.into_iter();
        let mut next = || -> Result<Option<StoredDoc>> {
            let Some((doc, hash, gen)) = docs.next() else {
                return Ok(None);
            };
            let mut units = Vec::new();
            let mut stmt = tx.prepare_cached(
                "SELECT n, text, running, heading, quality FROM units WHERE doc = ?1",
            )?;
            let mut rows = stmt.query([doc])?;
            while let Some(r) = rows.next()? {
                let bytes: Vec<u8> = r.get(1)?;
                let text = decompress(&bytes)?;
                let running = running_lines(r.get(2)?);
                units.push(UnitData {
                    n: r.get(0)?,
                    text: clean::strip_running(&text, &running),
                    heading: r.get(3)?,
                    weight: weight(r.get::<_, String>(4)? != "poor"),
                });
            }
            Ok(Some((UnitsKey { hash, gen, doc }, units)))
        };
        self.engine.rebuild(&tx, &mut next)?;
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('index_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [INDEX_VERSION.to_string()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Write a new generation of `doc.hash` and make it searchable, replacing the
    /// previous one, in one transaction; also clears the hash's queue entry and
    /// outcome. Returns the new generation.
    pub(crate) fn write_doc(&mut self, doc: &NewDoc) -> Result<u32> {
        crash_point("before_tx")?;
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let last: Option<u32> = tx
            .prepare_cached("SELECT last FROM gens WHERE hash = ?1")?
            .query_row([doc.hash], |r| r.get(0))
            .optional()?;
        let gen = last.unwrap_or(0) + 1;
        tx.prepare_cached(
            "INSERT INTO gens (hash, last) VALUES (?1, ?2)
             ON CONFLICT(hash) DO UPDATE SET last = excluded.last",
        )?
        .execute(params![doc.hash, gen])?;
        self.engine.remove(&tx, &doc.hash)?;
        tx.prepare_cached("DELETE FROM docs WHERE hash = ?1")?
            .execute([doc.hash])?;
        let chars: u64 = doc
            .units
            .iter()
            .map(|u| u.text.chars().count() as u64)
            .sum();
        let needs_ocr = doc.units.iter().filter(|u| u.needs_ocr).count();
        tx.prepare_cached(
            "INSERT INTO docs (hash, gen, kind, text_version, units, chars, lang,
                               watermark_lines, needs_ocr, written_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?
        .execute(params![
            doc.hash,
            gen,
            doc.kind,
            doc.text_version,
            doc.units.len(),
            chars,
            doc.lang,
            doc.watermark_lines,
            needs_ocr,
            now()
        ])?;
        let id = tx.last_insert_rowid();
        {
            let mut ins = tx.prepare_cached(
                "INSERT INTO units (doc, n, label, heading, chars, text, running, quality,
                                    needs_ocr, spine, char_from, char_to)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            )?;
            for unit in &doc.units {
                ins.execute(params![
                    id,
                    unit.n,
                    unit.label,
                    unit.heading,
                    unit.text.chars().count(),
                    compress(&unit.text)?,
                    running_column(&unit.running),
                    if unit.quality_ok { "ok" } else { "poor" },
                    unit.needs_ocr,
                    unit.spine,
                    unit.char_from,
                    unit.char_to
                ])?;
            }
            let mut ins = tx.prepare_cached(
                "INSERT INTO outline (doc, pos, level, title, n) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for (pos, (level, title, n)) in doc.outline.iter().enumerate() {
                ins.execute(params![id, pos, level, title, n])?;
            }
        }
        let data: Vec<UnitData> = doc.units.iter().map(NewUnit::searchable).collect();
        let texts: Vec<UnitText<'_>> = data.iter().map(UnitData::as_text).collect();
        self.engine.add(
            &tx,
            &UnitsKey {
                hash: doc.hash,
                gen,
                doc: id,
            },
            &texts,
        )?;
        crash_point("in_tx")?;
        tx.prepare_cached("DELETE FROM queue WHERE hash = ?1")?
            .execute([doc.hash])?;
        tx.prepare_cached("DELETE FROM outcomes WHERE hash = ?1")?
            .execute([doc.hash])?;
        tx.commit()?;
        crash_point("after_tx")?;
        Ok(gen)
    }

    /// Remove everything stored for `hash` (§4.6 purge): engine rows, text, outcome,
    /// queue entry and orphan record, in one transaction. Its generation counter stays.
    pub(crate) fn purge(&mut self, hash: &ContentHash) -> Result<()> {
        let tx = self.conn.transaction()?;
        self.engine.remove(&tx, hash)?;
        for table in ["docs", "outcomes", "queue", "orphans"] {
            tx.prepare_cached(&format!("DELETE FROM {table} WHERE hash = ?1"))?
                .execute([hash])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The current generation of `hash`, if it has text.
    pub fn doc(&self, hash: &ContentHash) -> Result<Option<DocInfo>> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT hash, gen, kind, text_version, units, chars, written_at
                 FROM docs WHERE hash = ?1",
            )?
            .query_row([hash], |r| {
                Ok(DocInfo {
                    hash: r.get(0)?,
                    gen: r.get(1)?,
                    kind: r.get(2)?,
                    text_version: r.get(3)?,
                    units: r.get(4)?,
                    chars: r.get(5)?,
                    written_at: r.get(6)?,
                })
            })
            .optional()?)
    }

    /// Unit `n` of generation `gen` of `hash` (any generation when `gen` is `None`).
    pub fn unit(&self, hash: &ContentHash, gen: Option<u32>, n: u32) -> Result<Option<StoredUnit>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {UNIT_COLUMNS} FROM docs d JOIN units u ON u.doc = d.id
             WHERE d.hash = ?1 AND u.n = ?2 AND (?3 IS NULL OR d.gen = ?3)"
        ))?;
        let mut rows = stmt.query(params![hash, n, gen])?;
        match rows.next()? {
            Some(r) => Ok(Some(stored_unit(hash, r)?)),
            None => Ok(None),
        }
    }

    /// The section of `hash` (an EPUB or text file) that holds character `offset` of
    /// spine document `spine`: the last section of that spine document starting at or
    /// before it, else its first one.
    pub fn unit_at(
        &self,
        hash: &ContentHash,
        spine: u32,
        offset: u32,
    ) -> Result<Option<StoredUnit>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {UNIT_COLUMNS} FROM docs d JOIN units u ON u.doc = d.id
             WHERE d.hash = ?1 AND u.spine = ?2
             ORDER BY (u.char_from <= ?3) DESC,
                      CASE WHEN u.char_from <= ?3 THEN -u.char_from ELSE u.char_from END
             LIMIT 1"
        ))?;
        let mut rows = stmt.query(params![hash, spine, offset])?;
        match rows.next()? {
            Some(r) => Ok(Some(stored_unit(hash, r)?)),
            None => Ok(None),
        }
    }

    /// The outline of the current generation of `hash`: `(level, title, unit)`.
    pub fn outline(&self, hash: &ContentHash) -> Result<Vec<(u32, String, Option<u32>)>> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT o.level, o.title, o.n FROM docs d JOIN outline o ON o.doc = d.id
                 WHERE d.hash = ?1 ORDER BY o.pos",
            )?
            .query_map([hash], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Size of the index folder's database files in bytes.
    pub fn bytes(&self) -> u64 {
        ["", "-wal"]
            .iter()
            .filter_map(|s| std::fs::metadata(self.folder.path.join(format!("{DB_FILE}{s}"))).ok())
            .map(|m| m.len())
            .sum()
    }
}
