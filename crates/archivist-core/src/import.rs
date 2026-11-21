//! Import of a Library Desk (Python prototype) library (design §11).
//!
//! A prototype library is a folder with `library.sqlite3` at its root and no
//! `.archivist/`. [`detect`] recognizes one; [`run`] turns the folder into an Archivist
//! library and carries over what the prototype knew:
//!
//! - `library.kind` picks the preset (`Comics` → comics, `TTRPGs` → ttrpg, anything
//!   else → custom, whose levels are the prototype's filing hierarchy).
//! - Tag types become node types. Types in the prototype's hierarchy
//!   (`settings.hierarchy`) that are schema levels become levels (TTRPG `book_type` is
//!   the `category` level); the others become free tag types. Labels are kept.
//! - Tags become confirmed nodes: along each edition's hierarchy chain (the first tag
//!   per type, by `edition_tags.position`), plus every top-level and free tag. A
//!   further value of a hierarchy type cannot be represented (an item has one place)
//!   and is counted in [`ImportReport::tags_dropped`].
//! - Editions become items placed by hand (`assigned_by = user`, `grouping = user`):
//!   title, `volume` field (a number when it is one; TTRPG: `product` = title), reading
//!   status. The library is scanned first, and each edition's files are attached by
//!   path (the `preferred` file becomes the item's main, preferred blob). An item whose
//!   files already sit in the folders its place renders to is `filed`; otherwise it is
//!   `accepted` and the next plan moves it. Editions with no file left on disk are not
//!   imported (counted).
//!
//! The prototype's `library.sqlite3` is only read, never changed. If the import fails
//! or is cancelled, the new `.archivist/` folder is removed again, so it can be retried.

use crate::{
    analyze::LevelSpec,
    catalog,
    hash::ContentHash,
    library::{Library, META_DIR},
    ontology::{self, CONFIRMED},
    plan::{parent_of, PlanScope},
    review,
    scan::{ProgressSink, ScanProgress, ScanReport},
    schema::path_key,
    Error, Result,
};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use serde_json::{Map, Value};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use unicode_normalization::UnicodeNormalization;

/// The prototype's catalog file at the library root.
pub const LEGACY_DB: &str = "library.sqlite3";
/// `meta` key recording where a catalog was imported from (`library-desk:<id>`).
pub const META_IMPORTED_FROM: &str = "imported_from";

/// A prototype library found by [`detect`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LegacyInfo {
    /// Path of `library.sqlite3`.
    pub db: PathBuf,
    pub id: String,
    pub name: String,
    /// The prototype's `library.kind` (`Comics`, `TTRPGs` or a custom name).
    pub kind: String,
    /// The preset the import will use.
    pub preset: String,
    pub editions: u64,
    pub files: u64,
    pub tags: u64,
}

/// Stage of a running import.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportPhase {
    /// Scanning (hashing) the folder; `done`/`total` are the scan's.
    Scanning,
    /// Creating items; `done`/`total` count editions.
    Importing,
    /// Checking which items are already filed.
    Checking,
}

/// A progress update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportProgress {
    pub phase: ImportPhase,
    pub done: u64,
    /// 0 when unknown.
    pub total: u64,
    pub current_path: Option<String>,
}

/// Receives import progress. Called from worker threads, hence `Sync`.
pub trait ImportSink: Sync {
    fn progress(&self, update: ImportProgress);
}

impl<F: Fn(ImportProgress) + Sync> ImportSink for F {
    fn progress(&self, update: ImportProgress) {
        self(update)
    }
}

impl ImportSink for crate::scan::NoProgress {
    fn progress(&self, _update: ImportProgress) {}
}

/// What [`run`] did.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ImportReport {
    /// Preset of the new library.
    pub preset: String,
    /// Schema levels of the new library.
    pub levels: Vec<String>,
    /// Free tag types created from prototype tag types outside the hierarchy.
    pub free_types: Vec<String>,
    /// The scan of the folder.
    pub scan: ScanReport,
    /// Nodes created from prototype tags.
    pub nodes: usize,
    /// Items created from editions.
    pub items: usize,
    /// … of which already in place (`filed`).
    pub filed: usize,
    /// … of which placed but to be moved by the next plan (`accepted`).
    pub accepted: usize,
    /// … of which without a place (no hierarchy tags; left in the inbox).
    pub unplaced: usize,
    /// Prototype files attached to imported items.
    pub files_attached: usize,
    /// Prototype file paths not found on disk (or cloud-only, or excluded): not attached.
    pub files_missing: Vec<String>,
    /// Prototype file paths whose content already belongs to another imported edition
    /// (one content belongs to one item).
    pub files_shared: Vec<String>,
    /// Editions skipped because none of their files is on disk.
    pub editions_without_files: usize,
    /// Tags that could not be represented: a second value of a hierarchy type on one
    /// edition, a value whose parent level is missing, or an unused tag below the top
    /// level.
    pub tags_dropped: usize,
    /// The import was cancelled; nothing was kept.
    pub cancelled: bool,
}

/// The prototype's data, read up front.
struct Legacy {
    id: String,
    name: String,
    kind: String,
    /// Tag type ids of the filing hierarchy, outermost first, with "required".
    hierarchy: Vec<(String, bool)>,
    inbox: String,
    types: Vec<(String, String)>,
    /// tag id → (type id, name)
    tags: HashMap<String, (String, String)>,
    editions: Vec<Edition>,
}

struct Edition {
    id: i64,
    title: String,
    volume: String,
    reading: String,
    /// (tag id, position)
    tags: Vec<(String, i64)>,
    /// (path, preferred, missing), preferred first
    files: Vec<(String, bool, bool)>,
}

fn open_legacy(db: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if !(1..=2).contains(&version) {
        return Err(Error::Legacy(format!(
            "unsupported Library Desk catalog version {version}"
        )));
    }
    Ok(conn)
}

/// Preset for a prototype `library.kind`.
fn preset_for(kind: &str) -> &'static str {
    match kind.trim().to_lowercase().as_str() {
        "comics" | "comic" => "comics",
        "ttrpgs" | "ttrpg" => "ttrpg",
        _ => "custom",
    }
}

/// The prototype library at `root`, if it is one: `library.sqlite3` at the root, no
/// `.archivist/` folder, and a readable prototype catalog.
pub fn detect(root: &Path) -> Option<LegacyInfo> {
    let db = root.join(LEGACY_DB);
    if !db.is_file() || root.join(META_DIR).exists() {
        return None;
    }
    let conn = open_legacy(&db).ok()?;
    let (id, name, kind): (String, String, String) = conn
        .query_row("SELECT id, name, kind FROM library", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .ok()?;
    let count = |table: &str| -> Option<u64> {
        conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .ok()
    };
    Some(LegacyInfo {
        preset: preset_for(&kind).to_owned(),
        editions: count("editions")?,
        files: count("files")?,
        tags: count("tags")?,
        db,
        id,
        name,
        kind,
    })
}

fn read_legacy(db: &Path) -> Result<Legacy> {
    let conn = open_legacy(db)?;
    let (id, name, kind, settings): (String, String, String, String) =
        conn.query_row("SELECT id, name, kind, settings FROM library", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
    let settings: Value = serde_json::from_str(&settings).unwrap_or(Value::Null);
    let hierarchy = settings
        .get("hierarchy")
        .and_then(Value::as_array)
        .map(|levels| {
            levels
                .iter()
                .filter_map(|l| {
                    let ty = l.get("type")?.as_str()?.to_owned();
                    let required = l.get("required").and_then(Value::as_bool).unwrap_or(false);
                    Some((ty, required))
                })
                .collect()
        })
        .unwrap_or_default();
    let inbox = settings
        .get("inbox")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Inbox")
        .to_owned();
    let types = conn
        .prepare("SELECT id, label FROM tag_types ORDER BY id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
    let tags = conn
        .prepare("SELECT id, type_id, name FROM tags")?
        .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
        .collect::<rusqlite::Result<HashMap<String, (String, String)>>>()?;
    let has_volume = conn
        .prepare("SELECT 1 FROM pragma_table_info('editions') WHERE name = 'volume'")?
        .exists([])?;
    let sql = if has_volume {
        "SELECT id, title, volume, reading FROM editions ORDER BY id"
    } else {
        "SELECT id, title, '', reading FROM editions ORDER BY id"
    };
    let mut editions: Vec<Edition> = conn
        .prepare(sql)?
        .query_map([], |r| {
            Ok(Edition {
                id: r.get(0)?,
                title: r.get(1)?,
                volume: r.get(2)?,
                reading: r.get(3)?,
                tags: Vec::new(),
                files: Vec::new(),
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let index: HashMap<i64, usize> = editions
        .iter()
        .enumerate()
        .map(|(i, e)| (e.id, i))
        .collect();
    let mut stmt = conn.prepare(
        "SELECT edition_id, tag_id, position FROM edition_tags ORDER BY edition_id, position, tag_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })?;
    for row in rows {
        let (edition, tag, position) = row?;
        if let Some(&i) = index.get(&edition) {
            editions[i].tags.push((tag, position));
        }
    }
    let mut stmt = conn.prepare(
        "SELECT edition_id, path, preferred, missing FROM files
         ORDER BY edition_id, preferred DESC, id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, bool>(2)?,
            r.get::<_, bool>(3)?,
        ))
    })?;
    for row in rows {
        let (edition, path, preferred, missing) = row?;
        if let Some(&i) = index.get(&edition) {
            editions[i].files.push((path, preferred, missing));
        }
    }
    Ok(Legacy {
        id,
        name,
        kind,
        hierarchy,
        inbox,
        types,
        tags,
        editions,
    })
}

/// A prototype tag type id as an Archivist node type id (`[a-z0-9_-]`).
fn type_id_for(preset: &str, legacy: &str) -> String {
    let id: String = legacy
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    match (preset, id.as_str()) {
        ("ttrpg", "book_type" | "booktype" | "category") => "category".into(),
        _ if id.is_empty() => "tag".into(),
        _ => id,
    }
}

/// Turn the prototype library at `root` into an Archivist library (see the module
/// docs). Fails with [`Error::AlreadyLibrary`] if `root` has an `.archivist/` folder
/// and [`Error::NotLegacy`] if there is no prototype catalog. The prototype catalog is
/// left untouched; on failure or cancel the new `.archivist/` folder is removed.
pub fn run(root: &Path, progress: &dyn ImportSink, cancel: &AtomicBool) -> Result<ImportReport> {
    let meta = root.join(META_DIR);
    if meta.exists() {
        return Err(Error::AlreadyLibrary(root.to_owned()));
    }
    let db = root.join(LEGACY_DB);
    if !db.is_file() {
        return Err(Error::NotLegacy(root.to_owned()));
    }
    let legacy = read_legacy(&db)?;
    let result = import(root, &legacy, progress, cancel);
    let failed = match &result {
        Ok(report) => report.cancelled,
        Err(_) => true,
    };
    if failed {
        // Everything in it was made by this import; nothing outside it was changed.
        if let Err(e) = std::fs::remove_dir_all(&meta) {
            tracing::warn!(error = %e, "could not remove the partial import");
        }
    }
    result
}

fn import(
    root: &Path,
    legacy: &Legacy,
    progress: &dyn ImportSink,
    cancel: &AtomicBool,
) -> Result<ImportReport> {
    let preset = preset_for(&legacy.kind);
    let name = if legacy.name.trim().is_empty() {
        root.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Library".into())
    } else {
        legacy.name.trim().to_owned()
    };
    let mut library = Library::create(root, &name, preset)?;
    let mut report = ImportReport {
        preset: preset.to_owned(),
        ..ImportReport::default()
    };

    // Configuration: custom levels, the prototype's inbox, every extension it filed.
    let mut config = library.config().clone();
    let hierarchy: Vec<(String, bool)> = legacy
        .hierarchy
        .iter()
        .map(|(ty, required)| (type_id_for(preset, ty), *required))
        .collect();
    if preset == "custom" && !hierarchy.is_empty() {
        let mut levels: Vec<String> = Vec::new();
        let mut template = String::new();
        for (ty, required) in &hierarchy {
            if levels.contains(ty) {
                continue;
            }
            levels.push(ty.clone());
            let optional = if *required && levels.len() == 1 {
                ""
            } else {
                "?"
            };
            template.push_str(&format!("{{{ty}{optional}}}/"));
        }
        template.push_str("{file}");
        config.schema.levels = levels;
        config.schema.template = template;
    }
    let mut extensions: BTreeSet<String> = config.scan.extensions.iter().cloned().collect();
    for edition in &legacy.editions {
        for (path, ..) in &edition.files {
            if let Some((_, ext)) = path.rsplit('/').next().unwrap_or(path).rsplit_once('.') {
                if !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
                    extensions.insert(ext.to_ascii_lowercase());
                }
            }
        }
    }
    let mut ordered = config.scan.extensions.clone();
    ordered.extend(
        extensions
            .into_iter()
            .filter(|e| !config.scan.extensions.contains(e)),
    );
    config.scan.extensions = ordered;
    config.filing.inbox = legacy.inbox.clone();
    library.save_config(config)?;
    report.levels = library.config().schema.levels.clone();

    // Scan, so every file on disk is a blob with a location.
    let scan_sink = ScanAdapter(progress);
    report.scan = library.scan(&scan_sink, cancel)?;
    if report.scan.cancelled || cancel.load(Ordering::Relaxed) {
        report.cancelled = true;
        return Ok(report);
    }

    let node_levels: Vec<String> = LevelSpec::from_schema(&library.config().schema)
        .into_iter()
        .map(|l| l.type_id)
        .collect();
    let product_items = crate::analyze::product_items(&library.config().schema);
    let levels = library.config().schema.levels.clone();
    let mut placed_uids: Vec<String> = Vec::new();
    {
        let catalog = library.catalog_mut();
        let tx = catalog.conn_mut().transaction()?;

        // Node types: labels of the levels, free types for everything else.
        let mut type_map: HashMap<&str, String> = HashMap::new();
        for (legacy_type, label) in &legacy.types {
            let ty = type_id_for(preset, legacy_type);
            if levels.contains(&ty) {
                tx.execute(
                    "UPDATE node_types SET label = ?2 WHERE id = ?1",
                    params![ty, label],
                )?;
            } else {
                tx.execute(
                    "INSERT INTO node_types(id, label, parent_type, hierarchical)
                     VALUES (?1, ?2, NULL, 0)
                     ON CONFLICT(id) DO UPDATE SET label = excluded.label",
                    params![ty, label],
                )?;
                report.free_types.push(ty.clone());
            }
            type_map.insert(legacy_type.as_str(), ty);
        }
        let free: HashSet<String> = report.free_types.iter().cloned().collect();
        let mut nodes = Nodes::default();

        // Present locations by NFC path.
        let mut by_path: HashMap<String, ContentHash> = HashMap::new();
        {
            let mut stmt =
                tx.prepare("SELECT path, hash FROM locations WHERE state = 'present'")?;
            let rows = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<ContentHash>>(1)?))
            })?;
            for row in rows {
                if let (path, Some(hash)) = row? {
                    by_path.insert(path, hash);
                }
            }
        }

        let mut claimed: HashSet<ContentHash> = HashSet::new();
        let mut emptied: BTreeSet<i64> = BTreeSet::new();
        let mut used_tags: HashSet<&str> = HashSet::new();
        let total = legacy.editions.len() as u64;
        for (n, edition) in legacy.editions.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                report.cancelled = true;
                return Ok(report);
            }
            progress.progress(ImportProgress {
                phase: ImportPhase::Importing,
                done: n as u64,
                total,
                current_path: edition.files.first().map(|f| f.0.clone()),
            });

            // Files first: an edition with nothing on disk is not imported.
            let mut blobs: Vec<(ContentHash, String)> = Vec::new();
            for (path, _, _) in &edition.files {
                let key: String = path.nfc().collect();
                match by_path.get(&key) {
                    Some(hash) if claimed.contains(hash) => report.files_shared.push(path.clone()),
                    Some(hash) => {
                        claimed.insert(*hash);
                        blobs.push((*hash, key));
                    }
                    None => report.files_missing.push(path.clone()),
                }
            }
            if blobs.is_empty() {
                report.editions_without_files += 1;
                continue;
            }

            // Tags by Archivist type, in position order.
            let mut values: HashMap<&str, Vec<&str>> = HashMap::new();
            for (tag, _) in &edition.tags {
                let Some((legacy_type, tag_name)) = legacy.tags.get(tag) else {
                    continue;
                };
                let Some(ty) = type_map.get(legacy_type.as_str()) else {
                    continue;
                };
                used_tags.insert(tag.as_str());
                values
                    .entry(ty.as_str())
                    .or_default()
                    .push(tag_name.as_str());
            }

            // The hierarchy chain.
            let mut leaf: Option<i64> = None;
            let mut broken = false;
            for level in &node_levels {
                let Some(names) = values.get(level.as_str()) else {
                    continue;
                };
                report.tags_dropped += names.len() - 1;
                if broken {
                    report.tags_dropped += 1;
                    continue;
                }
                match nodes.get_or_create(&tx, level, leaf, names[0], &mut report)? {
                    Some(id) => leaf = Some(id),
                    None => {
                        broken = true;
                        report.tags_dropped += 1;
                    }
                }
            }
            // Free tags.
            let mut tag_nodes = Vec::new();
            for (ty, names) in &values {
                if !free.contains(*ty) {
                    continue;
                }
                for name in names {
                    if let Some(id) = nodes.get_or_create(&tx, ty, None, name, &mut report)? {
                        tag_nodes.push(id);
                    }
                }
            }

            // The item, with the edition's files.
            let uid = uuid::Uuid::new_v4().to_string();
            let title = if edition.title.trim().is_empty() {
                crate::scan::title_from_path(&blobs[0].1)
            } else {
                edition.title.trim().to_owned()
            };
            tx.execute(
                "INSERT INTO items(uid, title, reading, grouping) VALUES (?1, ?2, ?3, 'user')",
                params![uid, title, reading_for(&edition.reading)],
            )?;
            let item = tx.last_insert_rowid();
            let main_stem = stem(&blobs[0].1).to_owned();
            for (i, (hash, path)) in blobs.iter().enumerate() {
                let old: Option<i64> = tx
                    .query_row("SELECT item_id FROM blobs WHERE hash = ?1", [hash], |r| {
                        r.get(0)
                    })
                    .optional()?
                    .flatten();
                emptied.extend(old);
                let role = if i == 0 {
                    "main"
                } else if stem(path) == main_stem {
                    "alt-format"
                } else {
                    "extra"
                };
                tx.execute(
                    "UPDATE blobs SET item_id = ?2, role = ?3, preferred = ?4 WHERE hash = ?1",
                    params![hash, item, role, i == 0],
                )?;
            }
            report.files_attached += blobs.len();
            for node in tag_nodes {
                tx.execute(
                    "INSERT OR IGNORE INTO item_tags(item_id, node_id) VALUES (?1, ?2)",
                    params![item, node],
                )?;
            }

            let mut fields = Map::new();
            fields.insert("title".into(), Value::from(title.clone()));
            let volume = edition.volume.trim();
            if !volume.is_empty() {
                let value = match volume.parse::<i64>() {
                    Ok(n) => Value::from(n),
                    Err(_) => Value::from(volume),
                };
                fields.insert("volume".into(), value);
            }
            if product_items {
                fields.insert("product".into(), Value::from(title.clone()));
            }
            match leaf {
                Some(leaf) => {
                    let path = ontology::node_path(&tx, leaf)?;
                    review::assign_user(&tx, item, &path, Some(leaf), &fields)?;
                    placed_uids.push(uid);
                }
                None => {
                    tx.execute(
                        "UPDATE items SET fields = ?2 WHERE id = ?1",
                        params![item, Value::Object(fields).to_string()],
                    )?;
                    catalog::refresh_fts(&tx, [item])?;
                    report.unplaced += 1;
                }
            }
            report.items += 1;
        }

        // Every top-level and free tag is a node, used or not; an unused tag of a
        // deeper level has no parent to sit under.
        let top = node_levels.first().map(String::as_str);
        let mut rest: Vec<(&str, &str, bool)> = legacy
            .tags
            .iter()
            .filter_map(|(id, (legacy_type, name))| {
                let ty = type_map.get(legacy_type.as_str())?.as_str();
                Some((ty, name.as_str(), used_tags.contains(id.as_str())))
            })
            .collect();
        rest.sort();
        for (ty, name, used) in rest {
            if free.contains(ty) || Some(ty) == top {
                nodes.get_or_create(&tx, ty, None, name, &mut report)?;
            } else if !used {
                report.tags_dropped += 1;
            }
        }

        // The inbox items the scan made for the files now attached to editions.
        for id in emptied {
            let empty = !tx
                .prepare_cached("SELECT 1 FROM blobs WHERE item_id = ?1")?
                .exists([id])?;
            if empty {
                tx.execute("DELETE FROM items_fts WHERE rowid = ?1", [id])?;
                tx.execute("DELETE FROM items WHERE id = ?1", [id])?;
            }
        }
        tx.execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![META_IMPORTED_FROM, format!("library-desk:{}", legacy.id)],
        )?;
        ontology::bump_rev(&tx)?;
        tx.commit()?;
    }

    // Already in place? Then filed; else the next plan moves it.
    progress.progress(ImportProgress {
        phase: ImportPhase::Checking,
        done: 0,
        total: placed_uids.len() as u64,
        current_path: None,
    });
    let filed = if placed_uids.is_empty() {
        Vec::new()
    } else {
        let plan = library.plan(&PlanScope::Items(placed_uids.clone()))?;
        let mut moves_by_item: HashMap<&str, Vec<(&str, &str)>> = HashMap::new();
        for m in &plan.moves {
            moves_by_item
                .entry(m.item_uid.as_str())
                .or_default()
                .push((m.from.as_str(), m.to.as_str()));
        }
        plan.items
            .iter()
            .filter(|i| i.complete && !i.blocked && !i.fallback)
            .filter(|i| {
                moves_by_item.get(i.uid.as_str()).is_none_or(|moves| {
                    moves
                        .iter()
                        .all(|(from, to)| path_key(parent_of(from)) == path_key(parent_of(to)))
                })
            })
            .map(|i| i.uid.clone())
            .collect::<Vec<_>>()
    };
    {
        let tx = library.catalog_mut().conn_mut().transaction()?;
        for uid in &filed {
            tx.execute(
                "UPDATE items SET status = 'filed' WHERE uid = ?1 AND status = 'accepted'",
                [uid],
            )?;
        }
        tx.commit()?;
    }
    report.filed = filed.len();
    report.accepted = placed_uids.len() - filed.len();
    Ok(report)
}

/// File name without extension of a relative path.
fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    }
}

/// The prototype's reading status (`Unmarked`, `Unread`, `Reading`, `Read`).
fn reading_for(legacy: &str) -> &'static str {
    match legacy.trim().to_lowercase().as_str() {
        "unread" => "unread",
        "reading" => "reading",
        "read" => "read",
        _ => "unmarked",
    }
}

/// Nodes created or found during the import.
#[derive(Default)]
struct Nodes {
    cache: HashMap<(String, Option<i64>, String), Option<i64>>,
}

impl Nodes {
    /// The confirmed node `name` of `type_id` under `parent`, created if needed;
    /// `None` when such a node cannot sit there (its parent level is missing).
    fn get_or_create(
        &mut self,
        conn: &Connection,
        type_id: &str,
        parent: Option<i64>,
        name: &str,
        report: &mut ImportReport,
    ) -> Result<Option<i64>> {
        let name = name.trim();
        let key = (
            type_id.to_owned(),
            parent,
            crate::ontology::normalize::normalize_name(name),
        );
        if key.2.is_empty() {
            return Ok(None);
        }
        if let Some(found) = self.cache.get(&key) {
            return Ok(*found);
        }
        let found = if ontology::check_parent(conn, type_id, parent).is_err() {
            None
        } else if let Some(id) = ontology::find_sibling(conn, type_id, parent, name)? {
            Some(id)
        } else {
            report.nodes += 1;
            Some(ontology::insert_node(
                conn, type_id, parent, name, CONFIRMED,
            )?)
        };
        self.cache.insert(key, found);
        Ok(found)
    }
}

/// Scan progress as import progress.
struct ScanAdapter<'a>(&'a dyn ImportSink);

impl ProgressSink for ScanAdapter<'_> {
    fn progress(&self, update: ScanProgress) {
        self.0.progress(ImportProgress {
            phase: ImportPhase::Scanning,
            done: update.done,
            total: update.total,
            current_path: update.current_path,
        });
    }
}
