//! The assistant (design §7.5): an MCP client such as Claude, working through the
//! library's items on the user's own subscription. It reads the library through
//! [`ReadOnlyLibrary`] and answers per item: its type, tags and fields.
//!
//! - **Answers are look-up answers.** They are signals of the source [`SOURCE`] on the
//!   item's main file, so tags follow the tag rules (the user's own tags and removals
//!   win, "remove every tag from the assistant" works) and, when the library is
//!   organized, they feed the place suggestions like any look-up.
//! - **The library has one writer.** The assistant's process never writes the catalog:
//!   it queues each answer as a file in `.archivist/assistant/inbox/`
//!   ([`queue`]), and the program that has the library open applies the queue
//!   ([`Library::assistant_import`]): the app while it runs, else the next one to open
//!   the library.
//! - **The queue.** An item is pending until an answer for it was applied
//!   (`assistant_done`, by the content of its files) or is waiting in the inbox.
//! - **Reading needs this computer's permission** ([`allowed`]): without it the
//!   assistant sees titles, paths, types and tags, never the files' contents.

use crate::{
    catalog::refresh_fts,
    library::{write_atomic, LibraryConfig},
    ontology::{self, normalize::normalize_name},
    tags, ContentHash, Error, Library, ReadOnlyLibrary, Result,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

/// The look-up id the assistant's answers are stored under.
pub const PROVIDER: &str = "assistant";
/// `signals.source` (and tag source) of the assistant's answers.
pub const SOURCE: &str = "provider:assistant";
/// Folder of queued answers, inside `.archivist/`.
pub const INBOX_DIR: &str = "assistant/inbox";
/// Most tags in one answer.
pub const MAX_TAGS: usize = 40;
/// Longest tag or field value (characters).
const MAX_VALUE_CHARS: usize = 120;
/// Longest note.
const MAX_NOTE_CHARS: usize = 500;
/// Confidence of an answer's signals (look-up answers below 0.5 are not applied).
const CONFIDENCE: f64 = 0.9;
/// Fields an answer may set besides the library's levels.
const FIELDS: &[&str] = &[
    "title",
    "series",
    "volume",
    "issue",
    "year",
    "author",
    "publisher",
    "isbn",
];
/// Per-machine permission to read file contents (in [`crate::home::dir`]).
pub const ALLOWED_FILE: &str = "assistant-allowed.json";

/// What the assistant says about one item. Every part is optional; an answer with none
/// marks the item as looked at ("nothing to add").
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    pub uid: String,
    /// One of the library's types (`[types] list`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_type: Option<String>,
    /// Tag group id → values (`genre`, `topics`, …).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tags: BTreeMap<String, Vec<String>>,
    /// Field → value (`series`, `year`, a level such as `system`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, String>,
    /// Why, or why nothing ("can't tell what this is").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// An item the assistant has not answered for yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingItem {
    pub uid: String,
    pub title: String,
    /// Its type so far (from a name), if any.
    pub item_type: Option<String>,
    /// Paths of its files (at most [`PENDING_PATHS`]), relative to the library.
    pub paths: Vec<String>,
    pub file_count: u64,
    /// The product it is a part of (a map of an adventure).
    pub part_of: Option<String>,
}

/// Paths listed per pending item.
pub const PENDING_PATHS: usize = 5;

/// How far the assistant has come.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Progress {
    /// Items with files on disk.
    pub items: u64,
    /// Of them, answered (applied).
    pub done: u64,
    /// Answers waiting in the inbox.
    pub queued: u64,
}

/// What [`Library::assistant_import`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ImportReport {
    pub applied: usize,
    /// Answers that could not be applied (moved to `inbox/failed/` with the reason).
    pub failed: Vec<String>,
}

/// The inbox of the library whose `.archivist/` folder is `meta_dir`.
pub fn inbox_dir(meta_dir: &Path) -> PathBuf {
    meta_dir.join(INBOX_DIR)
}

/// Queue `answer` for the library's writer (atomic: a reader never sees half a file).
/// The file is named so that answers apply in the order given.
pub fn queue(meta_dir: &Path, answer: &Answer) -> Result<PathBuf> {
    let dir = inbox_dir(meta_dir);
    fs::create_dir_all(&dir)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let path = dir.join(format!("{nanos:024}-{}.json", answer.uid));
    let json = serde_json::to_vec_pretty(answer).map_err(|e| Error::Conflict(e.to_string()))?;
    write_atomic(&path, &json)?;
    Ok(path)
}

/// Queued answer files, oldest first.
fn queued_files(meta_dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(inbox_dir(meta_dir))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    files
}

/// Uids of the items with an answer waiting in the inbox.
pub fn queued_uids(meta_dir: &Path) -> HashSet<String> {
    queued_files(meta_dir)
        .iter()
        .filter_map(|p| {
            p.file_stem()?
                .to_str()?
                .split_once('-')
                .map(|(_, uid)| uid.to_owned())
        })
        .collect()
}

fn too_long(what: &str, value: &str, max: usize) -> Error {
    Error::Conflict(format!(
        "{what} '{}…' is longer than {max} characters",
        value.chars().take(20).collect::<String>()
    ))
}

/// Check `answer` against the library: its type one of the library's, its tag groups
/// active ones, its fields known ones, nothing too long. The error says what is
/// allowed, for the assistant to correct itself.
pub(crate) fn validate(conn: &Connection, config: &LibraryConfig, answer: &Answer) -> Result<()> {
    if let Some(t) = &answer.item_type {
        // The library's types, their plurals and the preset's spellings ("Subclass").
        let mut seed = crate::preset::Preset::get(&config.kind)
            .map(|p| p.seed)
            .unwrap_or_default();
        tags::seed_types(&mut seed, &config.types.list);
        let norm = normalize_name(t);
        let known = seed.get(tags::TYPE).is_some_and(|types| {
            types.iter().any(|node| {
                std::iter::once(&node.name)
                    .chain(&node.aliases)
                    .any(|n| normalize_name(n) == norm)
            })
        });
        if !known {
            return Err(Error::Conflict(format!(
                "'{t}' is not one of this library's types: {}",
                config.types.list.join(", ")
            )));
        }
    }
    let facets: Vec<(String, String)> = tags::active_facets(conn)?
        .into_iter()
        .filter(|(id, _)| id != tags::TYPE)
        .collect();
    let count: usize = answer.tags.values().map(Vec::len).sum();
    if count > MAX_TAGS {
        return Err(Error::Conflict(format!("at most {MAX_TAGS} tags per item")));
    }
    for (facet, values) in &answer.tags {
        if !facets.iter().any(|(id, _)| id == facet) {
            let ids: Vec<&str> = facets.iter().map(|(id, _)| id.as_str()).collect();
            return Err(Error::Conflict(format!(
                "'{facet}' is not a tag group of this library: {}",
                ids.join(", ")
            )));
        }
        for value in values {
            if value.chars().count() > MAX_VALUE_CHARS {
                return Err(too_long("the tag", value, MAX_VALUE_CHARS));
            }
        }
    }
    for (field, value) in &answer.fields {
        let known = FIELDS.contains(&field.as_str()) || config.schema.levels.contains(field);
        if !known {
            return Err(Error::Conflict(format!(
                "'{field}' is not a field Archivist knows: {}, {}",
                FIELDS.join(", "),
                config.schema.levels.join(", ")
            )));
        }
        if value.chars().count() > MAX_VALUE_CHARS {
            return Err(too_long("the value", value, MAX_VALUE_CHARS));
        }
    }
    if let Some(note) = &answer.note {
        if note.chars().count() > MAX_NOTE_CHARS {
            return Err(too_long("the note", note, MAX_NOTE_CHARS));
        }
    }
    Ok(())
}

/// The item `uid` names, following the redirects of joined items.
fn item_of(conn: &Connection, uid: &str) -> Result<Option<(i64, String)>> {
    let uid = conn
        .query_row(
            "SELECT new_uid FROM item_redirects WHERE old_uid = ?1",
            [uid],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .unwrap_or_else(|| uid.to_owned());
    Ok(conn
        .query_row("SELECT id FROM items WHERE uid = ?1", [&uid], |r| r.get(0))
        .optional()?
        .map(|id| (id, uid)))
}

/// SQL: the type of item `i` (an applied tag of the type group).
const TYPE_OF: &str = "(SELECT n.name FROM item_tags t JOIN nodes n ON n.id = t.node_id
   WHERE t.item_id = i.id AND t.state = 'applied' AND n.type_id = 'type' LIMIT 1)";

/// Items with a file on disk that the assistant has not answered for, oldest first,
/// leaving out `skip` (answers waiting in the inbox).
/// SQL: items with a file on disk (`present`) and items the assistant answered for
/// (`done`), each worked out once: asked per item, SQLite walked every present location
/// for every item (minutes on a library of 20,000 files).
const PRESENT_DONE: &str = "WITH present AS (
       SELECT DISTINCT b.item_id AS id FROM locations l JOIN blobs b ON b.hash = l.hash
       WHERE +l.state = 'present' AND b.item_id IS NOT NULL),
     done AS (
       SELECT DISTINCT b.item_id AS id FROM assistant_done d JOIN blobs b ON b.hash = d.hash
       WHERE b.item_id IS NOT NULL)";

pub(crate) fn pending(
    conn: &Connection,
    limit: usize,
    skip: &HashSet<String>,
) -> Result<Vec<PendingItem>> {
    let mut stmt = conn.prepare(&format!(
        "{PRESENT_DONE}
         SELECT i.id, i.uid, i.title, {TYPE_OF},
                (SELECT p.title FROM items p WHERE p.id = i.part_of),
                (SELECT count(*) FROM blobs b WHERE b.item_id = i.id)
         FROM items i JOIN present ON present.id = i.id
         WHERE i.id NOT IN (SELECT id FROM done)
         ORDER BY i.id"
    ))?;
    let mut paths = conn.prepare_cached(
        "SELECT min(l.path) FROM blobs b JOIN locations l ON l.hash = b.hash
         WHERE b.item_id = ?1 AND +l.state = 'present'
         GROUP BY b.hash ORDER BY b.preferred DESC, b.role = 'main' DESC, min(l.path)
         LIMIT ?2",
    )?;
    let mut out = Vec::new();
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        if out.len() >= limit {
            break;
        }
        let uid: String = r.get(1)?;
        if skip.contains(&uid) {
            continue;
        }
        let id: i64 = r.get(0)?;
        out.push(PendingItem {
            uid,
            title: r.get(2)?,
            item_type: r.get(3)?,
            part_of: r.get(4)?,
            file_count: r.get(5)?,
            paths: paths
                .query_map(params![id, PENDING_PATHS as i64], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?,
        });
    }
    Ok(out)
}

pub(crate) fn progress(conn: &Connection, queued: u64) -> Result<Progress> {
    let (items, done) = conn.query_row(
        &format!(
            "{PRESENT_DONE}
             SELECT count(*), count(done.id) FROM present LEFT JOIN done ON done.id = present.id"
        ),
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(Progress {
        items,
        done,
        queued,
    })
}

/// Apply `answer` inside the caller's transaction: replace the assistant's signals on
/// the item's main file, mark its files answered, bring its tags up to date.
fn apply(
    conn: &Connection,
    config: &LibraryConfig,
    seed: &BTreeMap<String, Vec<crate::preset::SeedNode>>,
    answer: &Answer,
) -> Result<()> {
    validate(conn, config, answer)?;
    let (id, _) = item_of(conn, &answer.uid)?
        .ok_or_else(|| Error::Conflict(format!("there is no item {}", answer.uid)))?;
    let hashes: Vec<ContentHash> = conn
        .prepare_cached(
            "SELECT hash FROM blobs WHERE item_id = ?1
             ORDER BY preferred DESC, role = 'main' DESC, first_seen, hash",
        )?
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let Some(main) = hashes.first() else {
        return Err(Error::Conflict(format!(
            "item {} has no file to answer for",
            answer.uid
        )));
    };
    for hash in &hashes {
        conn.execute(
            "DELETE FROM signals WHERE hash = ?1 AND source = ?2",
            params![hash, SOURCE],
        )?;
    }
    let mut insert = conn.prepare_cached(
        "INSERT INTO signals(hash, source, key, value, confidence) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    if let Some(t) = &answer.item_type {
        insert.execute(params![main, SOURCE, tags::TYPE, t.trim(), CONFIDENCE])?;
    }
    for (facet, values) in &answer.tags {
        for value in values.iter().map(|v| v.trim()).filter(|v| !v.is_empty()) {
            insert.execute(params![main, SOURCE, facet, value, CONFIDENCE])?;
        }
    }
    for (field, value) in &answer.fields {
        let value = value.trim();
        if !value.is_empty() {
            insert.execute(params![main, SOURCE, field, value, CONFIDENCE])?;
        }
    }
    drop(insert);
    set_fields(conn, config, id, &answer.fields)?;
    set_place(conn, config, id, &answer.fields)?;
    let json = serde_json::to_string(answer).map_err(|e| Error::Conflict(e.to_string()))?;
    let now = crate::journal::unix_now();
    for hash in &hashes {
        conn.execute(
            "INSERT INTO assistant_done(hash, done, answer) VALUES (?1, ?2, ?3)
             ON CONFLICT(hash) DO UPDATE SET done = excluded.done, answer = excluded.answer",
            params![hash, now, json],
        )?;
    }
    tags::sync(conn, seed, Some(&[id]))?;
    refresh_fts(conn, [id])?;
    Ok(())
}

/// Fields that are values of the item itself (not folder levels: those are its place,
/// [`set_place`]).
fn item_fields(config: &LibraryConfig, answer: &BTreeMap<String, String>) -> Map<String, Value> {
    let levels = &config.schema.levels;
    answer
        .iter()
        .map(|(k, v)| (k.as_str(), v.trim()))
        .filter(|(k, v)| !v.is_empty() && !levels.iter().any(|l| l == k))
        .map(|(k, v)| {
            let value = match v.parse::<i64>() {
                Ok(n) if matches!(k, "volume" | "year") => Value::from(n),
                _ => Value::from(v),
            };
            (k.to_owned(), value)
        })
        .collect()
}

/// Put the answer's fields on item `id`: its title and fields (volume, year, …) change
/// right away, as file names are made from them when organizing. A value the user
/// chose for an item they placed themselves stays. The item's title and fields from
/// before the first answer are kept for [`Library::assistant_reset`].
fn set_fields(
    conn: &Connection,
    config: &LibraryConfig,
    id: i64,
    answer: &BTreeMap<String, String>,
) -> Result<()> {
    let given = item_fields(config, answer);
    if given.is_empty() {
        return Ok(());
    }
    remember_before(conn, id)?;
    let (title, current, by_user): (String, String, bool) = conn.query_row(
        "SELECT title, fields, assigned_by IS 'user' FROM items WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let mut fields: Map<String, Value> = serde_json::from_str(&current).unwrap_or_default();
    for (key, value) in given {
        let theirs = fields.get(&key).is_some_and(|v| !v.is_null() && v != "");
        if by_user && theirs {
            continue;
        }
        fields.insert(key, value);
    }
    let new_title = fields
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or(title);
    conn.execute(
        "UPDATE items SET title = ?2, fields = ?3 WHERE id = ?1",
        params![id, new_title, Value::Object(fields).to_string()],
    )?;
    Ok(())
}

/// An item's place, status and how it was placed, as [`remember_before`] keeps them.
#[derive(Debug, Default, Serialize, Deserialize)]
struct PlaceBefore {
    /// (value, source) of each level value.
    values: Vec<(i64, String)>,
    status: String,
    assigned_by: Option<String>,
}

/// Keep item `id`'s title, fields and place from before the assistant's first answer,
/// for [`Library::assistant_reset`] (once: later answers keep the first state).
fn remember_before(conn: &Connection, id: i64) -> Result<()> {
    let values: Vec<(i64, String)> = conn
        .prepare_cached(
            "SELECT t.node_id, t.source FROM item_tags t JOIN nodes n ON n.id = t.node_id
             JOIN node_types ty ON ty.id = n.type_id
             WHERE t.item_id = ?1 AND t.state = 'applied' AND ty.hierarchical",
        )?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let (status, assigned_by): (String, Option<String>) = conn.query_row(
        "SELECT status, assigned_by FROM items WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let place = serde_json::to_string(&PlaceBefore {
        values,
        status,
        assigned_by,
    })
    .unwrap_or_default();
    conn.execute(
        "INSERT OR IGNORE INTO assistant_before(item_id, title, fields, place)
         SELECT id, title, fields, ?2 FROM items WHERE id = ?1",
        params![id, place],
    )?;
    Ok(())
}

/// Put the answer's folder-level values on item `id` right away (design §4.3): each
/// level it names gets that value (one the library has by that name or alias, else a
/// new proposed one), the item's other levels keep theirs. An undecided item that then
/// has every required level is placed: `accepted`, assigned by the assistant, its
/// suggestion gone. A place the user chose stays; an item in a folder left as it is
/// (`kept`) gets none.
fn set_place(
    conn: &Connection,
    config: &LibraryConfig,
    id: i64,
    answer: &BTreeMap<String, String>,
) -> Result<()> {
    let levels = crate::analyze::LevelSpec::from_schema(&config.schema);
    let given: Vec<(&str, &str)> = levels
        .iter()
        .filter_map(|l| {
            let value = answer.get(&l.type_id)?.trim();
            (!value.is_empty()).then_some((l.type_id.as_str(), value))
        })
        .collect();
    if given.is_empty() {
        return Ok(());
    }
    // A place the user chose stays, and an item in a folder left as it is gets none.
    let leave: bool = conn.query_row(
        "SELECT assigned_by IS 'user' OR status = 'kept' FROM items WHERE id = ?1",
        [id],
        |r| r.get(0),
    )?;
    if leave {
        return Ok(());
    }
    remember_before(conn, id)?;
    let mut nodes = Vec::with_capacity(given.len());
    for (type_id, value) in given {
        nodes.push(ontology::value_of(
            conn,
            type_id,
            value,
            ontology::PROPOSED,
        )?);
    }
    ontology::set_item_levels(conn, id, &nodes, SOURCE)?;
    let place = ontology::item_path(conn, id)?;
    let complete = levels
        .iter()
        .filter(|l| !l.optional)
        .all(|l| place.iter().any(|n| n.type_id == l.type_id));
    if complete {
        let placed = conn.execute(
            "UPDATE items SET status = 'accepted', assigned_by = 'assistant'
             WHERE id = ?1 AND status IN ('inbox', 'proposed')",
            [id],
        )?;
        if placed > 0 {
            conn.execute("DELETE FROM suggestions WHERE item_id = ?1", [id])?;
        }
    }
    ontology::bump_rev(conn)?;
    Ok(())
}

/// The fields the assistant gave item `id` (keys of its answer's signals), so a
/// placement keeps their values instead of a suggestion's.
pub(crate) fn answered_keys(conn: &Connection, id: i64) -> Result<Vec<String>> {
    let keys: Vec<String> = conn
        .prepare_cached(
            "SELECT DISTINCT s.key FROM signals s JOIN blobs b ON b.hash = s.hash
             WHERE b.item_id = ?1 AND s.source = ?2",
        )?
        .query_map(params![id, SOURCE], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(keys
        .into_iter()
        .filter(|k| FIELDS.contains(&k.as_str()))
        .collect())
}

impl Library {
    /// Apply one answer of the assistant now (see the module docs).
    pub fn assistant_apply(&mut self, answer: &Answer) -> Result<()> {
        self.ensure_owner()?;
        let seed = self.seed();
        let config = self.config().clone();
        let tx = self.catalog_mut().conn_mut().transaction()?;
        apply(&tx, &config, &seed, answer)?;
        tx.commit()?;
        Ok(())
    }

    /// Apply the answers waiting in the inbox, oldest first, and remove them. One that
    /// cannot be applied (no such item any more, a type the library no longer has) is
    /// moved to `inbox/failed/` with the reason, so it is not tried again.
    pub fn assistant_import(&mut self) -> Result<ImportReport> {
        self.ensure_owner()?;
        let meta = self.meta_dir();
        let files = queued_files(&meta);
        let mut report = ImportReport::default();
        if files.is_empty() {
            return Ok(report);
        }
        let seed = self.seed();
        let config = self.config().clone();
        for path in files {
            let outcome = fs::read(&path)
                .map_err(Error::from)
                .and_then(|bytes| {
                    serde_json::from_slice::<Answer>(&bytes)
                        .map_err(|e| Error::Conflict(format!("unreadable answer: {e}")))
                })
                .and_then(|answer| {
                    let tx = self.catalog_mut().conn_mut().transaction()?;
                    apply(&tx, &config, &seed, &answer)?;
                    tx.commit()?;
                    Ok(())
                });
            match outcome {
                Ok(()) => {
                    report.applied += 1;
                    let _ = fs::remove_file(&path);
                }
                Err(e) => {
                    let name = path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    tracing::warn!(file = %name, error = %e, "assistant answer not applied");
                    let failed = inbox_dir(&meta).join("failed");
                    let _ = fs::create_dir_all(&failed);
                    let _ = fs::rename(&path, failed.join(&name));
                    let _ = fs::write(failed.join(format!("{name}.error.txt")), e.to_string());
                    report.failed.push(format!("{name}: {e}"));
                }
            }
        }
        Ok(report)
    }

    /// Forget every answer of the assistant: its tags go (as the user's removals, see
    /// [`crate::Catalog::tags_remove_source`]), items get back the title and fields they
    /// had before, and every item is pending again.
    pub fn assistant_reset(&mut self) -> Result<usize> {
        self.ensure_owner()?;
        let removed = self.catalog_mut().tags_remove_source(SOURCE)?;
        let tx = self.catalog_mut().conn_mut().transaction()?;
        let restored: Vec<i64> = tx
            .prepare(
                "UPDATE items SET title = b.title, fields = b.fields
                 FROM assistant_before b WHERE b.item_id = items.id RETURNING items.id",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let places: Vec<(i64, String)> = tx
            .prepare("SELECT item_id, place FROM assistant_before WHERE place IS NOT NULL")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (item, place) in places {
            let Ok(before) = serde_json::from_str::<PlaceBefore>(&place) else {
                continue;
            };
            let placed_by_assistant: bool = tx.query_row(
                "SELECT assigned_by IS 'assistant' FROM items WHERE id = ?1",
                [item],
                |r| r.get(0),
            )?;
            // Only the assistant's own changes go: a place the user (or an accepted
            // suggestion) set since stays.
            let current = ontology::item_path(&tx, item)?;
            let theirs = tx
                .prepare_cached(
                    "SELECT count(*) FROM item_tags WHERE item_id = ?1 AND source = ?2",
                )?
                .query_row(params![item, SOURCE], |r| r.get::<_, i64>(0))?;
            if theirs == 0 && !placed_by_assistant && !current.is_empty() {
                continue;
            }
            ontology::clear_item_path(&tx, item)?;
            for (node, source) in &before.values {
                let exists: bool = tx
                    .prepare_cached("SELECT 1 FROM nodes WHERE id = ?1")?
                    .exists([node])?;
                if exists {
                    ontology::set_item_levels(&tx, item, &[*node], source)?;
                }
            }
            if placed_by_assistant {
                let status = match before.status.as_str() {
                    // Its suggestion went when it was placed: the refresh below makes a
                    // new one.
                    "proposed" => "inbox",
                    s => s,
                };
                tx.execute(
                    "UPDATE items SET status = ?2, assigned_by = ?3 WHERE id = ?1",
                    params![item, status, before.assigned_by],
                )?;
            }
        }
        tx.execute("DELETE FROM assistant_before", [])?;
        tx.execute("DELETE FROM signals WHERE source = ?1", [SOURCE])?;
        tx.execute("DELETE FROM assistant_done", [])?;
        refresh_fts(&tx, restored)?;
        ontology::bump_rev(&tx)?;
        tx.commit()?;
        self.refresh_suggestions()?;
        Ok(removed)
    }
}

impl ReadOnlyLibrary {
    /// Items the assistant has not answered for, leaving out those with an answer in the
    /// inbox (at most `limit`).
    pub fn assistant_pending(&self, limit: usize) -> Result<Vec<PendingItem>> {
        let skip = queued_uids(&self.meta_dir());
        pending(self.catalog_ref().conn(), limit, &skip)
    }

    /// How far the assistant has come.
    pub fn assistant_progress(&self) -> Result<Progress> {
        let queued = queued_uids(&self.meta_dir()).len() as u64;
        progress(self.catalog_ref().conn(), queued)
    }

    /// Check an answer as [`Library::assistant_import`] will, before queueing it.
    pub fn assistant_check(&self, answer: &Answer) -> Result<()> {
        let conn = self.catalog_ref().conn();
        validate(conn, self.config(), answer)?;
        if item_of(conn, &answer.uid)?.is_none() {
            return Err(Error::Conflict(format!("there is no item {}", answer.uid)));
        }
        Ok(())
    }

    /// The active tag groups with up to `per_facet` of their most used values, so the
    /// assistant reuses names ("Marvel", not "Marvel Comics").
    pub fn assistant_vocabulary(
        &self,
        per_facet: usize,
    ) -> Result<Vec<(String, String, Vec<String>)>> {
        let conn = self.catalog_ref().conn();
        let mut values = conn.prepare(
            "SELECT n.name FROM nodes n JOIN item_tags t ON t.node_id = n.id
             WHERE n.type_id = ?1 AND t.state = 'applied'
             GROUP BY n.id ORDER BY count(*) DESC, n.sort_name LIMIT ?2",
        )?;
        tags::active_facets(conn)?
            .into_iter()
            .map(|(id, label)| {
                let names = values
                    .query_map(params![id, per_facet as i64], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<String>>>()?;
                Ok((id, label, names))
            })
            .collect()
    }
}

/// Whether this computer lets the assistant read the contents of the library `id`.
pub fn allowed(library_id: &str) -> bool {
    allowed_ids().contains(library_id)
}

fn allowed_ids() -> HashSet<String> {
    crate::home::dir()
        .and_then(|dir| fs::read(dir.join(ALLOWED_FILE)).ok())
        .and_then(|bytes| serde_json::from_slice::<Vec<String>>(&bytes).ok())
        .unwrap_or_default()
        .into_iter()
        .collect()
}

/// Let the assistant read the contents of the library `id` on this computer, or not.
pub fn set_allowed(library_id: &str, allow: bool) -> Result<()> {
    let dir = crate::home::dir()
        .ok_or_else(|| Error::Conflict("no settings folder for this user".into()))?;
    fs::create_dir_all(&dir)?;
    let mut ids = allowed_ids();
    if allow {
        ids.insert(library_id.to_owned());
    } else {
        ids.remove(library_id);
    }
    let mut ids: Vec<String> = ids.into_iter().collect();
    ids.sort();
    let json = serde_json::to_vec_pretty(&ids).map_err(|e| Error::Conflict(e.to_string()))?;
    write_atomic(&dir.join(ALLOWED_FILE), &json)
}

// ---- Reading an item -------------------------------------------------------------------

/// What [`ReadOnlyLibrary::assistant_read`] reads at most.
#[derive(Debug, Clone, Copy)]
pub struct ReadLimits {
    /// Characters of text.
    pub max_chars: usize,
    /// Pages of a document read for text.
    pub pages: usize,
    /// Pictures (pages of a comic, a folder's images, the first page of a PDF without
    /// much text, such as a map).
    pub max_images: usize,
    /// Long edge of a picture, in pixels.
    pub image_px: u32,
}

impl Default for ReadLimits {
    fn default() -> Self {
        ReadLimits {
            max_chars: 6_000,
            pages: 4,
            max_images: 2,
            image_px: 1_280,
        }
    }
}

/// Most characters ever read for the assistant, and most pictures.
pub const MAX_CHARS: usize = 40_000;
pub const MAX_IMAGES: usize = 6;
/// A PDF with less text than this on its first pages also gets its first page as a
/// picture (a map, a scanned page).
const LITTLE_TEXT: usize = 300;

/// What the assistant may see of an item: text, pictures (JPEG) and notes on what could
/// not be read.
#[derive(Debug, Default)]
pub struct Content {
    pub text: String,
    pub truncated: bool,
    pub images: Vec<Vec<u8>>,
    pub notes: Vec<String>,
}

impl Content {
    fn push_text(&mut self, text: &str, max: usize) -> bool {
        let room = max.saturating_sub(self.text.chars().count());
        if room == 0 {
            self.truncated = true;
            return false;
        }
        if !self.text.is_empty() {
            self.text.push_str("\n\n");
        }
        let taken: String = text.chars().take(room).collect();
        if taken.len() < text.len() {
            self.truncated = true;
        }
        self.text.push_str(&taken);
        !self.truncated
    }

    fn push_image(&mut self, bytes: &[u8], limits: &ReadLimits) {
        if self.images.len() >= limits.max_images {
            return;
        }
        let picture = crate::thumbs::cover::decode(bytes, None).and_then(|image| {
            let px = limits.image_px;
            let image = if image.width() > px || image.height() > px {
                image.resize(px, px, image::imageops::FilterType::Triangle)
            } else {
                image
            };
            crate::thumbs::encode_jpeg(&image)
        });
        match picture {
            Ok(jpeg) => self.images.push(jpeg),
            Err(e) => self
                .notes
                .push(format!("a picture could not be read ({e})")),
        }
    }
}

/// The note when reading is not allowed on this computer.
pub const NOT_ALLOWED: &str = "Reading this library's files isn't allowed on this computer. \
    In Archivist, turn on Library settings > Assistant > \"Let the assistant read this \
    library's files\". Until then, judge items by their titles, paths, types and tags.";

impl ReadOnlyLibrary {
    /// Read item `uid` for the assistant within `limits`: text of a PDF's or EPUB's first
    /// pages, pages of a comic, the pictures of a folder, the first page of a PDF that is
    /// mostly a picture. Needs this computer's permission ([`allowed`]); PDFs need the
    /// page renderer.
    pub fn assistant_read(
        &self,
        uid: &str,
        renderer: Option<&crate::thumbs::RenderConfig>,
        limits: ReadLimits,
    ) -> Result<Content> {
        use crate::reader::{BookKind, ComicBook};
        if !allowed(self.id()) {
            return Err(Error::Conflict(NOT_ALLOWED.into()));
        }
        let limits = ReadLimits {
            max_chars: limits.max_chars.min(MAX_CHARS),
            max_images: limits.max_images.min(MAX_IMAGES),
            pages: limits.pages.max(1),
            image_px: limits.image_px.clamp(256, 2_048),
        };
        let detail = self
            .item_get(uid)?
            .ok_or_else(|| Error::Conflict(format!("there is no item {uid}")))?;
        let root = std::path::absolute(self.root()).unwrap_or_else(|_| self.root().to_owned());
        // Files on disk, the item's main one first.
        let files: Vec<(PathBuf, String)> = detail
            .blobs
            .iter()
            .filter_map(|b| {
                let at = b.locations.iter().find(|l| l.state == "present")?;
                Some((root.join(&at.disk_path), b.media_type.clone()))
            })
            .collect();
        let mut content = Content::default();
        let Some((main, media)) = files.first() else {
            content
                .notes
                .push("none of its files is on this computer".into());
            return Ok(content);
        };
        let pictures = |content: &mut Content, paths: Vec<PathBuf>| match ComicBook::files(paths) {
            Ok(book) => {
                for n in 0..book.page_count().min(limits.max_images) {
                    match book.page(n) {
                        Ok((bytes, _)) => content.push_image(&bytes, &limits),
                        Err(e) => content
                            .notes
                            .push(format!("page {} could not be read ({e})", n + 1)),
                    }
                }
            }
            Err(e) => content
                .notes
                .push(format!("the pictures could not be read ({e})")),
        };
        match BookKind::of(main, media) {
            Some(BookKind::Pdf) => {
                let Some(config) = renderer else {
                    content
                        .notes
                        .push("PDFs can't be read on this computer (no page renderer)".into());
                    return Ok(content);
                };
                let mut pages = 0;
                let outcome =
                    crate::thumbs::render::pdf_text(config, main, config.timeout(), |page| {
                        pages += 1;
                        let more = content.push_text(page.text.trim(), limits.max_chars);
                        if more && pages < limits.pages {
                            std::ops::ControlFlow::Continue(())
                        } else {
                            std::ops::ControlFlow::Break(())
                        }
                    });
                use crate::thumbs::render::TextOutcome;
                match outcome {
                    TextOutcome::Done(text) => {
                        if (text.header.pages as usize) > pages {
                            content.truncated = true;
                        }
                    }
                    TextOutcome::Cancelled => content.truncated = true,
                    TextOutcome::Declined(why)
                    | TextOutcome::Crashed(why)
                    | TextOutcome::TimedOut(why)
                    | TextOutcome::Unavailable(why) => {
                        content
                            .notes
                            .push(format!("its text could not be read ({why})"));
                    }
                }
                if content.text.chars().count() < LITTLE_TEXT && limits.max_images > 0 {
                    match crate::thumbs::render::render_within(
                        config,
                        main,
                        limits.image_px,
                        config.timeout(),
                    ) {
                        crate::thumbs::render::Outcome::Image(image) => {
                            match crate::thumbs::encode_jpeg(&image) {
                                Ok(jpeg) => content.images.push(jpeg),
                                Err(e) => content
                                    .notes
                                    .push(format!("its first page could not be drawn ({e})")),
                            }
                        }
                        _ => content
                            .notes
                            .push("its first page could not be drawn".into()),
                    }
                }
            }
            Some(BookKind::Epub) => {
                let sections = fs::File::open(main)
                    .map_err(crate::extract::ReadError::from)
                    .and_then(|file| {
                        crate::index::sections::epub_sections(
                            file,
                            &std::sync::atomic::AtomicBool::new(false),
                        )
                    });
                match sections {
                    Ok(Some(sections)) => {
                        for section in &sections.sections {
                            if !content.push_text(section.text.trim(), limits.max_chars) {
                                break;
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(e) => content
                        .notes
                        .push(format!("its text could not be read ({e})")),
                }
            }
            Some(BookKind::Comic) => match ComicBook::open(main) {
                Ok(book) => {
                    for n in 0..book.page_count().min(limits.max_images) {
                        if let Ok((bytes, _)) = book.page(n) {
                            content.push_image(&bytes, &limits);
                        }
                    }
                }
                Err(e) => content
                    .notes
                    .push(format!("its pages could not be read ({e})")),
            },
            Some(BookKind::Image) => {
                let images: Vec<PathBuf> = files
                    .iter()
                    .filter(|(p, m)| BookKind::of(p, m) == Some(BookKind::Image))
                    .map(|(p, _)| p.clone())
                    .collect();
                pictures(&mut content, images);
            }
            None => {
                let ext = main
                    .extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                content.notes.push(format!(
                    "Archivist can't read .{ext} files; judge it by its name, folder and type"
                ));
            }
        }
        Ok(content)
    }
}
