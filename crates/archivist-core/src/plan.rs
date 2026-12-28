//! Filing plans (design §8, step 1): where every file of the placed items should live
//! according to the schema template, as a list of moves plus everything that blocks or
//! is left alone. Building a plan never touches the disk except to check which target
//! paths are already taken.
//!
//! Items in scope are `accepted` ones (and `filed` ones, so a changed template re-files
//! them; files already in place are `unchanged`). Per blob one present location is
//! planned (one already at its target if there is one, else the first path); further
//! copies are reported as duplicates left in place. Placed items whose template cannot
//! be rendered (a missing field) go into their place's folders keeping their file
//! names (`{level}/…/{file}`); items without a place use the fallback template. A
//! folder of images moves as one folder named after the item, keeping its file names.
//! The template names the videos of a movie or episode; what belongs to one (subtitles,
//! posters, trailers) goes with it ([`companion_target`]).

use crate::{
    catalog::{Catalog, PAGE_ROLE},
    filing::fsops,
    folders::{self, Roots},
    hash::ContentHash,
    library::{FilingMode, LibraryConfig},
    ontology::PathNode,
    schema::{path_key, sanitize_component, Template},
    video, Result,
};
use rusqlite::types::Value as SqlValue;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

/// Which items a plan covers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "uids")]
pub enum PlanScope {
    /// Every accepted (or filed) item.
    #[default]
    All,
    /// Only these items (full uids).
    Items(Vec<String>),
}

/// One file to move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Move {
    pub item_uid: String,
    pub hash: ContentHash,
    /// Catalog path (NFC).
    pub from: String,
    /// On-disk spelling of `from` when it differs (Unicode normalization).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_disk: Option<String>,
    pub to: String,
}

/// Moves that cannot happen: their items are left out of the plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collision {
    /// The contested target path.
    pub to: String,
    /// Items that are blocked.
    pub items: Vec<String>,
    pub reason: String,
}

/// A file that stays where it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placed {
    pub item_uid: String,
    pub hash: ContentHash,
    pub path: String,
}

/// Something the plan leaves out, with the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub item_uid: String,
    pub path: Option<String>,
    pub reason: String,
}

/// An item covered by the plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanItem {
    pub uid: String,
    pub title: String,
    /// Status before applying.
    pub status: String,
    /// Rendered with the fallback template.
    pub fallback: bool,
    /// Every file with content is present and planned: applying files the item.
    pub complete: bool,
    /// Excluded because of a collision.
    pub blocked: bool,
}

/// A filing plan. Deterministic for the same catalog, config and disk state (apart
/// from `id` and `created`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub id: String,
    /// Unix seconds.
    pub created: i64,
    pub mode: FilingMode,
    /// Sorted by target path.
    pub moves: Vec<Move>,
    /// Folders the moves will create (relative), sorted.
    pub new_folders: Vec<String>,
    pub collisions: Vec<Collision>,
    /// Files already at their target.
    pub unchanged: Vec<Placed>,
    /// Further copies of planned content; they stay where they are.
    pub duplicates: Vec<Placed>,
    pub skipped: Vec<Skipped>,
    pub items: Vec<PlanItem>,
}

impl Plan {
    /// "Move 132 files into 14 folders".
    pub fn summary(&self) -> String {
        let folders: BTreeSet<&str> = self.moves.iter().map(|m| parent_of(&m.to)).collect();
        match self.mode {
            FilingMode::CatalogOnly => {
                let n = self.items.iter().filter(|i| !i.blocked).count();
                format!("File {n} {} (catalog only)", plural(n, "item", "items"))
            }
            FilingMode::Move => format!(
                "Move {} {} into {} {}",
                self.moves.len(),
                plural(self.moves.len(), "file", "files"),
                folders.len(),
                plural(folders.len(), "folder", "folders")
            ),
        }
    }

    /// The plan without the given items (the user excluded them in the preview).
    pub fn without_items(&self, uids: &[String]) -> Plan {
        let mut plan = self.clone();
        let keep = |uid: &String| !uids.contains(uid);
        plan.moves.retain(|m| keep(&m.item_uid));
        plan.items.retain(|i| keep(&i.uid));
        plan.unchanged.retain(|p| keep(&p.item_uid));
        plan.duplicates.retain(|p| keep(&p.item_uid));
        plan.skipped.retain(|s| keep(&s.item_uid));
        plan
    }
}

pub(crate) fn plural<'a>(n: usize, one: &'a str, many: &'a str) -> &'a str {
    if n == 1 {
        one
    } else {
        many
    }
}

/// Folder part of a relative path (`""` for the root).
pub(crate) fn parent_of(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..i])
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// One location of a blob.
#[derive(Debug, Clone)]
struct Loc {
    path: String,
    disk: Option<String>,
    state: String,
}

impl Loc {
    /// The folder of the library it is in (its prefix, see [`crate::folders`]).
    fn folder(&self) -> &str {
        folders::split(&self.path).0
    }

    /// Its path in that folder.
    fn inside(&self) -> &str {
        folders::inner(&self.path)
    }
}

/// A blob of an item with its locations.
#[derive(Debug, Clone)]
struct BlobRow {
    hash: ContentHash,
    role: String,
    locations: Vec<Loc>,
}

struct ItemRow {
    id: i64,
    uid: String,
    title: String,
    status: String,
    fields: Map<String, Value>,
}

/// Field values of an item for rendering.
struct Values<'a> {
    item: &'a ItemRow,
    path: &'a [PathNode],
    product_level: Option<&'a str>,
    /// Primary tags by (item id, facet) of the tag levels.
    tags: &'a HashMap<(i64, String), String>,
}

fn json_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().filter_map(json_text).collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        _ => None,
    }
}

impl Values<'_> {
    fn get(&self, name: &str, file: &str, original: &str) -> Option<String> {
        match name {
            "file" => return Some(file.to_owned()),
            "original_path" => return Some(original.to_owned()),
            "ext" => {
                let name = file_name(file);
                return match name.rfind('.') {
                    Some(i) if i > 0 => Some(name[i + 1..].to_owned()),
                    _ => None,
                };
            }
            _ => {}
        }
        if let Some(node) = self.path.iter().rev().find(|n| n.type_id == name) {
            return Some(node.name.clone());
        }
        if let Some(tag) = self.tags.get(&(self.item.id, name.to_owned())) {
            return Some(tag.clone());
        }
        if let Some(value) = self.item.fields.get(name).and_then(json_text) {
            return Some(value);
        }
        if name == crate::tags::DECADE {
            let year: i64 = self
                .item
                .fields
                .get("year")
                .and_then(json_text)?
                .parse()
                .ok()?;
            return (1800..2200)
                .contains(&year)
                .then(|| crate::tags::decade_name(year / 10 * 10));
        }
        if name == "title" || Some(name) == self.product_level {
            return Some(self.item.title.clone());
        }
        None
    }
}

/// An item in scope: the item, its blobs with their locations, and its online-only
/// files that were never read (placeholder locations, no content yet).
type Loaded = (ItemRow, Vec<BlobRow>, Vec<String>);

/// [`Skipped::reason`] of an online-only cloud file (not on this computer).
pub const CLOUD_REASON: &str = "cloud file not downloaded yet";
/// Why an item waits whose files are in a folder of the library that is not there now.
const UNAVAILABLE_REASON: &str = "its folder is not connected";

/// Load the items in scope with their blobs and locations.
fn load(catalog: &Catalog, scope: &PlanScope) -> Result<Vec<Loaded>> {
    let conn = catalog.conn();
    let (filter, args): (&str, Vec<SqlValue>) = match scope {
        PlanScope::All => ("i.status IN ('accepted', 'filed')", Vec::new()),
        PlanScope::Items(uids) => (
            "i.status IN ('accepted', 'filed') AND i.uid IN (SELECT value FROM json_each(?1))",
            vec![SqlValue::Text(
                serde_json::to_string(uids).expect("uids serialize"),
            )],
        ),
    };
    let mut items: Vec<ItemRow> = conn
        .prepare(&format!(
            "SELECT i.id, i.uid, i.title, i.status, i.fields FROM items i
             WHERE {filter} ORDER BY i.sort_title, i.id"
        ))?
        .query_map(rusqlite::params_from_iter(args.clone()), |r| {
            let fields: String = r.get(4)?;
            Ok(ItemRow {
                id: r.get(0)?,
                uid: r.get(1)?,
                title: r.get(2)?,
                status: r.get(3)?,
                fields: match serde_json::from_str(&fields) {
                    Ok(Value::Object(map)) => map,
                    _ => Map::new(),
                },
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut blobs: HashMap<i64, Vec<BlobRow>> = HashMap::new();
    let mut stmt = conn.prepare(&format!(
        "SELECT b.item_id, b.hash, l.path, l.disk_path, l.state, b.role
         FROM items i JOIN blobs b ON b.item_id = i.id
         JOIN locations l ON l.hash = b.hash
         WHERE {filter}
         ORDER BY b.item_id, b.preferred DESC, b.hash, l.path"
    ))?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.clone()), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, ContentHash>(1)?,
            Loc {
                path: r.get(2)?,
                disk: r.get(3)?,
                state: r.get(4)?,
            },
            r.get::<_, String>(5)?,
        ))
    })?;
    for row in rows {
        let (item, hash, loc, role) = row?;
        let list = blobs.entry(item).or_default();
        match list.last_mut() {
            Some(blob) if blob.hash == hash => blob.locations.push(loc),
            _ => list.push(BlobRow {
                hash,
                role,
                locations: vec![loc],
            }),
        }
    }
    drop(stmt);
    let mut placeholders: HashMap<i64, Vec<String>> = HashMap::new();
    let mut stmt = conn.prepare(&format!(
        "SELECT l.item_id, l.path FROM items i JOIN locations l ON l.item_id = i.id
         WHERE {filter} AND l.state = 'pending' ORDER BY l.item_id, l.path"
    ))?;
    for row in stmt.query_map(rusqlite::params_from_iter(args), |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })? {
        let (item, path) = row?;
        placeholders.entry(item).or_default().push(path);
    }
    items.sort_by(|a, b| a.uid.cmp(&b.uid).then(a.id.cmp(&b.id)));
    Ok(items
        .into_iter()
        .map(|item| {
            let rows = blobs.remove(&item.id).unwrap_or_default();
            let cloud = placeholders.remove(&item.id).unwrap_or_default();
            (item, rows, cloud)
        })
        .collect())
}

/// In a library of videos, give every movie or episode its own copy of the files several of
/// them have (the same subtitles or advert in many releases). The catalog knows such a file
/// once, as one movie's; on disk every folder has its own, which goes with its video.
fn share_files(catalog: &Catalog, shelf: video::Shelf, loaded: &mut [Loaded]) -> Result<()> {
    struct Copy {
        hash: ContentHash,
        item: Option<i64>,
        loc: Loc,
    }
    let conn = catalog.conn();
    let mut stmt = conn.prepare(
        "SELECT b.hash, b.item_id, l.path, l.disk_path, l.state
         FROM locations l JOIN blobs b ON b.hash = l.hash
         WHERE l.state = 'present' ORDER BY l.path",
    )?;
    let copies: Vec<Copy> = stmt
        .query_map([], |r| {
            Ok(Copy {
                hash: r.get(0)?,
                item: r.get(1)?,
                loc: Loc {
                    path: r.get(2)?,
                    disk: r.get(3)?,
                    state: r.get(4)?,
                },
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut count: HashMap<ContentHash, usize> = HashMap::new();
    for copy in copies.iter().filter(|c| !video::is_video(&c.loc.path)) {
        *count.entry(copy.hash).or_default() += 1;
    }
    let shared = |hash: &ContentHash| count.get(hash).is_some_and(|n| *n > 1);
    if !count.values().any(|n| *n > 1) {
        return Ok(());
    }
    // Which video each file lies beside, folder of the library by folder.
    let mut folders: HashMap<&str, Vec<String>> = HashMap::new();
    for copy in &copies {
        let (prefix, inside) = folders::split(&copy.loc.path);
        folders.entry(prefix).or_default().push(inside.to_owned());
    }
    let mut beside: HashMap<String, String> = HashMap::new();
    for (prefix, paths) in &folders {
        for (file, video) in crate::analyze::video::companions(paths, shelf) {
            beside.insert(folders::join(prefix, &file), folders::join(prefix, &video));
        }
    }
    let videos: HashMap<&str, i64> = copies
        .iter()
        .filter(|c| is_main_video(Some(shelf), &c.loc.path))
        .filter_map(|c| Some((c.loc.path.as_str(), c.item?)))
        .collect();
    let holders: HashSet<i64> = videos.values().copied().collect();
    // The movies' own copies: item → content and where.
    let mut own: HashMap<i64, Vec<(ContentHash, Loc)>> = HashMap::new();
    let mut owned: HashSet<&str> = HashSet::new();
    for copy in copies.iter().filter(|c| shared(&c.hash)) {
        let item = beside
            .get(&copy.loc.path)
            .and_then(|video| videos.get(video.as_str()));
        // A file with an item of its own (grouped by hand) stays that item's.
        if let Some(item) = item.filter(|_| copy.item.is_some_and(|i| holders.contains(&i))) {
            owned.insert(&copy.loc.path);
            own.entry(*item)
                .or_default()
                .push((copy.hash, copy.loc.clone()));
        }
    }
    for (item, blobs, _) in loaded {
        for blob in blobs.iter_mut().filter(|b| shared(&b.hash)) {
            blob.locations.retain(|l| !owned.contains(l.path.as_str()));
        }
        blobs.retain(|b| !b.locations.is_empty());
        // Each is a file of its own, also two alike in one movie's folder (`Heat.srt` and
        // `Subs/English.srt`).
        for (hash, loc) in own.remove(&item.id).unwrap_or_default() {
            blobs.push(BlobRow {
                hash,
                role: "extra".into(),
                locations: vec![loc],
            });
        }
    }
    Ok(())
}

/// A subtitle still where its video was before Organize moved it.
struct Straggler {
    item: i64,
    hash: ContentHash,
    loc: Loc,
    /// Where the video was, inside its folder of the library.
    former: String,
    /// Where it is now (catalog path).
    video: String,
}

/// The subtitles an Organize run left behind, by its journals: versions before 0.4 moved only
/// one copy of a file several videos have, and none of a type they did not know. They are
/// taken out of `loaded`, where another video's copy may stand for them.
fn stragglers(
    catalog: &Catalog,
    shelf: video::Shelf,
    meta: &std::path::Path,
    loaded: &mut [Loaded],
) -> Result<Vec<Straggler>> {
    // Where each file was, any number of runs ago → where it is.
    let mut now: HashMap<String, String> = HashMap::new();
    // Where a file is → where it was.
    let mut before: HashMap<String, Vec<String>> = HashMap::new();
    for journal in crate::journal::load_all(meta)? {
        for e in journal.entries {
            if e.state == crate::journal::EntryState::Done && is_main_video(Some(shelf), &e.from) {
                let mut names = before.remove(&e.from).unwrap_or_default();
                names.push(e.from);
                for name in &names {
                    now.insert(name.clone(), e.to.clone());
                }
                before.insert(e.to, names);
            }
        }
    }
    if now.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = catalog.conn().prepare(
        "SELECT l.path, l.disk_path, l.state, b.hash, b.item_id,
                i.grouping = 'auto' AND (b.role = 'extra' OR i.assigned_by IS NULL)
         FROM locations l JOIN blobs b ON b.hash = l.hash JOIN items i ON i.id = b.item_id
         WHERE l.state = 'present'",
    )?;
    let files: Vec<(Loc, ContentHash, i64, bool)> = stmt
        .query_map([], |r| {
            let loc = Loc {
                path: r.get(0)?,
                disk: r.get(1)?,
                state: r.get(2)?,
            };
            Ok((loc, r.get(3)?, r.get(4)?, r.get(5)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let present: HashMap<&str, i64> = files
        .iter()
        .map(|(loc, _, item, _)| (loc.path.as_str(), *item))
        .collect();
    now.retain(|from, to| {
        !present.contains_key(from.as_str()) && present.contains_key(to.as_str())
    });
    // The folders as they were, for the same question as ever: whose is this file?
    let mut folders: HashMap<&str, Vec<String>> = HashMap::new();
    for path in present
        .keys()
        .copied()
        .chain(now.keys().map(String::as_str))
    {
        let (prefix, inside) = folders::split(path);
        folders.entry(prefix).or_default().push(inside.to_owned());
    }
    let mut was_beside: HashMap<String, String> = HashMap::new();
    for (prefix, paths) in &folders {
        for (file, video) in crate::analyze::video::companions(paths, shelf) {
            was_beside.insert(folders::join(prefix, &file), folders::join(prefix, &video));
        }
    }
    let mut out = Vec::new();
    for (loc, hash, _, free) in &files {
        if !*free || !video::is_subtitle(&loc.path) {
            continue;
        }
        let Some(former) = was_beside.get(&loc.path) else {
            continue;
        };
        let Some(video) = now.get(former) else {
            continue;
        };
        out.push(Straggler {
            item: present[video.as_str()],
            hash: *hash,
            loc: loc.clone(),
            former: folders::inner(former).to_owned(),
            video: video.clone(),
        });
    }
    let paths: HashSet<&str> = out.iter().map(|s| s.loc.path.as_str()).collect();
    for (_, blobs, _) in loaded {
        for blob in blobs.iter_mut() {
            // The only copy of a video's own file is no straggler of another's.
            blob.locations.retain(|l| !paths.contains(l.path.as_str()));
        }
        blobs.retain(|b| !b.locations.is_empty());
    }
    Ok(out)
}

/// Whether the file at `path` is known to have the content `hash`.
fn holds(catalog: &Catalog, path: &str, hash: &ContentHash) -> Result<bool> {
    Ok(catalog
        .conn()
        .prepare_cached(
            "SELECT 1 FROM locations WHERE path = ?1 AND hash = ?2 AND state = 'present'",
        )?
        .exists(rusqlite::params![path, hash])?)
}

/// `path` with a number before its extension: `Heat.en.srt` → `Heat.en.2.srt`.
fn numbered(path: &str, n: usize) -> String {
    let stem = target_stem(path);
    format!("{stem}.{n}{}", &path[stem.len()..])
}

/// Whether the relative path `path` lies inside the folder `folder` (`""`: the root),
/// compared by whole path components.
fn under(folder: &str, path: &str) -> bool {
    folder.is_empty()
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// `path` relative to `folder` when it lies inside it (by whole components), else its
/// file name. Never slices one path by a length taken from another (review O1).
fn relative_to<'a>(folder: &str, path: &'a str) -> &'a str {
    if folder.is_empty() {
        return path;
    }
    match path.strip_prefix(folder).and_then(|r| r.strip_prefix('/')) {
        Some(rest) if !rest.is_empty() => rest,
        _ => file_name(path),
    }
}

/// The folder of the library (its prefix) with a copy of most of an item's files; the
/// library folder first.
fn home_folder<'a>(blobs: &[(&BlobRow, Vec<&'a Loc>)]) -> &'a str {
    let mut counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for (_, locs) in blobs {
        let mut folders: Vec<&str> = locs.iter().map(|l| l.folder()).collect();
        folders.sort_unstable();
        folders.dedup();
        for folder in folders {
            *counts.entry(folder).or_default() += 1;
        }
    }
    let best = counts.values().max().copied().unwrap_or(0);
    counts
        .into_iter()
        .find(|(_, n)| *n == best)
        .map_or("", |(folder, _)| folder)
}

/// The deepest folder (`""`: the root) that holds a copy of every blob; ties go to the
/// first in sort order.
fn shared_folder(blobs: &[(&BlobRow, Vec<&Loc>)]) -> String {
    let mut candidates: BTreeSet<&str> = BTreeSet::new();
    for (_, locs) in blobs {
        for loc in locs {
            let mut dir = parent_of(loc.inside());
            while !dir.is_empty() && candidates.insert(dir) {
                dir = parent_of(dir);
            }
        }
    }
    candidates
        .into_iter()
        .filter(|dir| {
            blobs
                .iter()
                .all(|(_, locs)| locs.iter().any(|l| under(dir, l.inside())))
        })
        .fold(None::<&str>, |best, dir| match best {
            Some(b) if b.matches('/').count() >= dir.matches('/').count() => Some(b),
            _ => Some(dir),
        })
        .unwrap_or_default()
        .to_owned()
}

/// The folder a folder of images is filed into: named after the item at the place
/// `main_target` (where `template` puts its main image) says. A template that names
/// the file after the item (`{series} v{volume}.{ext}`) gives the folder that name
/// without the extension; one keeping file names (`…/{file}`) gives the folder above
/// it when that folder is the item's own (`{product}`, `{title}`), else a folder
/// titled after the item inside it. `None`: the template keeps the original path
/// (`{original_path}`), so the images stay together where they are.
fn image_folder(
    template: &Template,
    main_target: &str,
    main_ext: Option<&str>,
    title: &str,
    product_level: Option<&str>,
) -> Option<String> {
    let fields: Vec<&str> = template.file_fields().collect();
    if fields.contains(&"original_path") {
        return None;
    }
    if fields.contains(&"file") {
        let dir = parent_of(main_target);
        let own = template
            .parent_field()
            .is_some_and(|f| f == "title" || Some(f) == product_level);
        let folder = if own {
            dir.to_owned()
        } else if dir.is_empty() {
            sanitize_component(title)
        } else {
            format!("{dir}/{}", sanitize_component(title))
        };
        return Some(folder);
    }
    let stem = main_ext
        .and_then(|ext| main_target.strip_suffix(&format!(".{ext}")))
        .unwrap_or(main_target);
    let (dir, name) = match stem.rsplit_once('/') {
        Some((dir, name)) => (dir, name),
        None => ("", stem),
    };
    let name = sanitize_component(name);
    Some(if dir.is_empty() {
        name
    } else {
        format!("{dir}/{name}")
    })
}

/// Whether the file at `path` is a movie or episode itself, not a trailer or sample.
fn is_main_video(shelf: Option<video::Shelf>, path: &str) -> bool {
    video::is_video(path)
        && match shelf {
            Some(video::Shelf::Shows) => !video::is_show_extra(path),
            _ => !video::is_extra(path),
        }
}

/// Extras of several seasons with one name (`Series 1/Extras/Out-Takes.avi`, `Series
/// 2/Extras/…`) would land on each other in the show's `Extras`: they get their season
/// (or else their folder) in front.
fn tell_extras_apart(candidates: &mut [Candidate]) {
    let mut same: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, c) in candidates.iter().enumerate() {
        if video::is_video(&c.mv.from) && video::is_show_extra(&c.mv.from) {
            same.entry(path_key(&c.mv.to)).or_default().push(i);
        }
    }
    for list in same.into_values().filter(|list| list.len() > 1) {
        for i in list {
            let mv = &mut candidates[i].mv;
            let hint = video::season_hint(&mv.from)
                .unwrap_or_else(|| file_name(parent_of(&mv.from)).to_owned());
            let name = file_name(&mv.to);
            let dir = &mv.to[..mv.to.len() - name.len()];
            if !hint.is_empty() {
                mv.to = format!("{dir}{} - {name}", sanitize_component(&hint));
            }
        }
    }
}

/// What the template of a video library says about one file rather than the whole item:
/// two versions of a movie differ in these.
fn video_value(name: &str, path: &str) -> Option<String> {
    match name {
        "quality" => video::quality(path).label(),
        "part" => Some(format!("cd{}", video::movie(path)?.part?)),
        "cut" => video::movie(path)?.cut,
        _ => None,
    }
}

/// Where a file that belongs to a video goes, given the item's videos as `(path,
/// target)`: with the video's new name when it has its old one (`Heat.en.srt`), else
/// under its own name in the movie's folder (`own_folder`), else behind the video's name
/// (an episode shares its folder with others).
fn companion_target(path: &str, videos: &[(&str, String)], own_folder: bool) -> Option<String> {
    let name = file_name(path);
    let named = videos
        .iter()
        .filter_map(|(video, target)| {
            let stem = video::stem(file_name(video));
            Some((stem.len(), video::companion_suffix(stem, name)?, target))
        })
        .max_by_key(|(len, ..)| *len);
    if let Some((_, suffix, target)) = named {
        return Some(format!("{}{suffix}", target_stem(target)));
    }
    let (video, target) = videos.first()?;
    Some(if own_folder {
        let rel = relative_to(parent_of(video), path);
        match parent_of(target) {
            "" => rel.to_owned(),
            dir => format!("{dir}/{rel}"),
        }
    } else {
        format!("{}.{name}", target_stem(target))
    })
}

/// A path without its extension.
fn target_stem(path: &str) -> &str {
    &path[..path.len() - (file_name(path).len() - video::stem(file_name(path)).len())]
}

/// `{level}/…/{file}`: the folders of an item's place with its original file names,
/// for placed items the template cannot render (a comic without a volume number).
/// Levels the template marks optional stay optional.
fn place_template(config: &LibraryConfig) -> Result<Template> {
    let template = effective_template(&config.schema.template, &config.schema.tag_levels);
    let mut text = String::new();
    for level in &config.schema.levels {
        let optional = template.contains(&format!("{{{level}?"));
        text.push_str(&format!("{{{level}{}}}/", if optional { "?" } else { "" }));
    }
    text.push_str("{file}");
    Template::parse(&text)
}

/// `template` with every tag level made optional (`{universe}` → `{universe?}`): an
/// item without a tag of that group skips its folder.
pub(crate) fn effective_template(template: &str, tag_levels: &[String]) -> String {
    if tag_levels.is_empty() {
        return template.to_owned();
    }
    let mut out = String::with_capacity(template.len() + 8);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open..];
        if let Some(escaped) = after.strip_prefix("{{") {
            out.push_str("{{");
            rest = escaped;
            continue;
        }
        let Some(close) = after.find('}') else {
            out.push_str(after);
            return out;
        };
        let inner = &after[1..close];
        let name: String = inner
            .trim_start_matches(|c: char| !c.is_alphanumeric() && c != '_')
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        out.push('{');
        out.push_str(inner);
        if tag_levels.contains(&name) && !inner.ends_with('?') {
            out.push('?');
        }
        out.push('}');
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

/// A move candidate before collision checks.
struct Candidate {
    mv: Move,
    exists_on_disk: bool,
}

/// Build a filing plan for `scope` (see the module docs). `root` holds the library's folders:
/// every file stays in the one it is in.
pub fn plan_build(
    catalog: &Catalog,
    config: &LibraryConfig,
    root: &Roots,
    scope: &PlanScope,
) -> Result<Plan> {
    let tag_levels = &config.schema.tag_levels;
    let template = Template::parse(&effective_template(&config.schema.template, tag_levels))?;
    let fallback = Template::parse(&effective_template(&config.schema.fallback, tag_levels))?;
    let fallback_prefix = fallback.literal_prefix();
    let place = place_template(config)?;
    let node_levels = config.schema.node_levels();
    let product_level = node_levels
        .last()
        .filter(|l| **l == config.schema.item)
        .map(String::as_str);
    let primary = crate::tags::primary_tags(catalog.conn(), tag_levels)?;
    let shelf = video::Shelf::of_schema(&config.schema);

    let mut plan = Plan {
        id: new_plan_id(),
        created: crate::journal::unix_now(),
        mode: config.filing.mode,
        moves: Vec::new(),
        new_folders: Vec::new(),
        collisions: Vec::new(),
        unchanged: Vec::new(),
        duplicates: Vec::new(),
        skipped: Vec::new(),
        items: Vec::new(),
    };
    let paths = crate::ontology::Paths::new(catalog.conn())?;
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut spelling = FolderSpelling::new(root);
    // Files in an additional folder that is not there now (a drive that is off) wait.
    let away: HashSet<&str> = root
        .extra()
        .map(|(prefix, _)| prefix)
        .filter(|prefix| !root.available(prefix))
        .collect();
    let reachable = |path: &str| {
        let prefix = folders::split(path).0;
        prefix.is_empty() || (!away.contains(prefix) && root.base(prefix).is_ok())
    };

    let mut loaded = load(catalog, scope)?;
    if let Some(shelf) = shelf {
        share_files(catalog, shelf, &mut loaded)?;
    }
    let left_behind = match shelf {
        Some(shelf) => {
            let meta = root.main().join(crate::META_DIR);
            stragglers(catalog, shelf, &meta, &mut loaded)?
        }
        None => Vec::new(),
    };
    let mut late: Vec<Move> = Vec::new();
    for (item, blobs, cloud) in loaded {
        let path = paths.get(catalog.conn(), crate::ontology::PathOf::Item, item.id)?;
        let values = Values {
            item: &item,
            path: &path,
            product_level,
            tags: &primary,
        };
        let mut complete = true;
        // Online-only files never read are never moved (reading them would download
        // them): the item waits until they are available offline.
        for path in cloud {
            complete = false;
            plan.skipped.push(Skipped {
                item_uid: item.uid.clone(),
                path: Some(path),
                reason: CLOUD_REASON.into(),
            });
        }
        // One present location per blob: the first; a duplicate already at its target
        // is preferred below.
        let mut chosen: Vec<(&BlobRow, Vec<&Loc>)> = Vec::new();
        for blob in &blobs {
            let present: Vec<&Loc> = blob
                .locations
                .iter()
                .filter(|l| l.state == "present" && reachable(&l.path))
                .collect();
            if present.is_empty() {
                complete = false;
                let pending = blob.locations.iter().find(|l| l.state == "pending");
                plan.skipped.push(Skipped {
                    item_uid: item.uid.clone(),
                    path: blob.locations.first().map(|l| l.path.clone()),
                    reason: if pending.is_some() {
                        CLOUD_REASON.into()
                    } else if blob.locations.iter().any(|l| l.state == "present") {
                        UNAVAILABLE_REASON.into()
                    } else {
                        "file is missing".into()
                    },
                });
                continue;
            }
            chosen.push((blob, present));
        }
        // The copy of each blob that moves (first in its list): for a multi-file item,
        // the first one inside the deepest folder holding a copy of every file, so a
        // stray duplicate elsewhere neither moves nor flattens the item's structure.
        let common = if chosen.len() > 1 {
            let common = shared_folder(&chosen);
            let home = home_folder(&chosen).to_owned();
            for (_, locs) in &mut chosen {
                let best = locs
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| under(&common, l.inside()))
                    .min_by_key(|(_, l)| {
                        let path = l.inside();
                        (l.folder() != home, path.matches('/').count(), path)
                    })
                    .map(|(i, _)| i);
                if let Some(i) = best {
                    let loc = locs.remove(i);
                    locs.insert(0, loc);
                }
            }
            common
        } else {
            String::new()
        };
        let render = |template: &Template, loc: &Loc| {
            let file = if chosen.len() == 1 {
                file_name(&loc.path).to_owned()
            } else {
                relative_to(&common, loc.inside()).to_owned()
            };
            let original = match loc.inside().strip_prefix(&format!("{fallback_prefix}/")) {
                Some(rest) if !fallback_prefix.is_empty() => rest.to_owned(),
                _ => loc.inside().to_owned(),
            };
            template.render(&|name| {
                shelf
                    .filter(|_| is_main_video(shelf, &loc.path))
                    .and_then(|_| video_value(name, &loc.path))
                    .or_else(|| values.get(name, &file, &original))
            })
        };
        // Template first. An item with a place whose template lacks a field goes into
        // its place's folders keeping its file names; only items without a place (or
        // whose place cannot render) use the fallback. Decided for the whole item.
        let renders = |t: &Template| chosen.iter().all(|(_, locs)| render(t, locs[0]).is_ok());
        let mut use_fallback = false;
        let active = if renders(&template) {
            &template
        } else if !path.is_empty() && renders(&place) {
            &place
        } else {
            use_fallback = true;
            &fallback
        };
        // A folder of images moves as one folder named after the item, keeping its
        // file names (never one target per image, which would scatter or clash).
        let folder = if blobs.iter().any(|b| b.role == PAGE_ROLE) {
            chosen.first().and_then(|(_, locs)| {
                let main = locs[0];
                let ext = file_name(&main.path)
                    .rsplit_once('.')
                    .map(|(_, ext)| ext.to_owned());
                let target = render(active, main).ok()?;
                image_folder(active, &target, ext.as_deref(), &item.title, product_level)
            })
        } else {
            None
        };
        // Subtitles, posters and trailers follow the videos the template names.
        let keeps_names = active
            .file_fields()
            .any(|f| f == "file" || f == "original_path");
        let videos: Vec<(&str, String)> = if shelf.is_some() && !keeps_names {
            chosen
                .iter()
                .map(|(_, locs)| locs[0])
                .filter(|loc| is_main_video(shelf, &loc.path))
                .filter_map(|loc| Some((loc.inside(), render(active, loc).ok()?)))
                .collect()
        } else {
            Vec::new()
        };
        let own_folder = active.parent_field() == Some(video::MOVIE);
        let target_of = |loc: &Loc| match &folder {
            // About the whole season or show: it stays where it is.
            None if !videos.is_empty()
                && !own_folder
                && !video::is_video(&loc.path)
                && !videos
                    .iter()
                    .any(|(video, _)| video::belongs_to_episode(video, loc.inside())) =>
            {
                Ok(loc.inside().to_owned())
            }
            None if !videos.is_empty() && !is_main_video(shelf, &loc.path) => {
                companion_target(loc.inside(), &videos, own_folder).ok_or_else(Vec::new)
            }
            Some(dir) => {
                let file = if chosen.len() == 1 {
                    file_name(&loc.path)
                } else {
                    relative_to(&common, loc.inside())
                };
                Ok(if dir.is_empty() {
                    file.to_owned()
                } else {
                    format!("{dir}/{file}")
                })
            }
            None => render(active, loc),
        };
        let mut item_moves = Vec::new();
        let mut failed = None;
        for (blob, locs) in &chosen {
            let targets: Vec<(&Loc, std::result::Result<String, Vec<String>>)> = locs
                .iter()
                .map(|l| {
                    // Every file stays in its folder of the library.
                    let to =
                        target_of(l).map(|to| spelling.resolve(&folders::join(l.folder(), &to)));
                    (*l, to)
                })
                .collect();
            if let Some((loc, _)) = targets
                .iter()
                .find(|(loc, target)| target.as_deref() == Ok(loc.path.as_str()))
            {
                plan.unchanged.push(Placed {
                    item_uid: item.uid.clone(),
                    hash: blob.hash,
                    path: loc.path.clone(),
                });
                for other in locs.iter().filter(|l| l.path != loc.path) {
                    plan.duplicates.push(Placed {
                        item_uid: item.uid.clone(),
                        hash: blob.hash,
                        path: other.path.clone(),
                    });
                }
                continue;
            }
            let (loc, target) = &targets[0];
            match target {
                Ok(to) => {
                    item_moves.push(Move {
                        item_uid: item.uid.clone(),
                        hash: blob.hash,
                        from: loc.path.clone(),
                        from_disk: loc.disk.clone(),
                        to: to.clone(),
                    });
                    for other in locs.iter().skip(1) {
                        plan.duplicates.push(Placed {
                            item_uid: item.uid.clone(),
                            hash: blob.hash,
                            path: other.path.clone(),
                        });
                    }
                }
                Err(missing) => {
                    failed = Some(format!(
                        "the fallback template needs {}",
                        missing.join(", ")
                    ));
                    break;
                }
            }
        }
        if let Some(reason) = failed {
            plan.skipped.push(Skipped {
                item_uid: item.uid.clone(),
                path: None,
                reason,
            });
            plan.unchanged.retain(|p| p.item_uid != item.uid);
            plan.duplicates.retain(|p| p.item_uid != item.uid);
            continue;
        }
        for s in left_behind.iter().filter(|s| s.item == item.id) {
            let video = chosen.iter().map(|(_, l)| l[0]).find(|l| l.path == s.video);
            let Some(video) = video.filter(|_| reachable(&s.loc.path)) else {
                continue;
            };
            let Ok(target) = target_of(video) else {
                continue;
            };
            let videos = [(s.former.as_str(), target)];
            if let Some(to) = companion_target(s.loc.inside(), &videos, own_folder) {
                late.push(Move {
                    item_uid: item.uid.clone(),
                    hash: s.hash,
                    from: s.loc.path.clone(),
                    from_disk: s.loc.disk.clone(),
                    to: spelling.resolve(&folders::join(video.folder(), &to)),
                });
            }
        }
        for mv in item_moves {
            let exists_on_disk = path_taken(root, &mv.to);
            candidates.push(Candidate { mv, exists_on_disk });
        }
        plan.items.push(PlanItem {
            uid: item.uid.clone(),
            title: item.title.clone(),
            status: item.status.clone(),
            fallback: use_fallback,
            complete,
            blocked: false,
        });
    }

    if shelf == Some(video::Shelf::Shows) {
        tell_extras_apart(&mut candidates);
    }
    // A movie there is twice brings the same advert twice: one is enough, and the other
    // stays where it is instead of blocking the movie.
    let mut coming: HashMap<String, ContentHash> = plan
        .unchanged
        .iter()
        .map(|p| (path_key(&p.path), p.hash))
        .collect();
    if shelf.is_some() {
        candidates.retain(|c| {
            let same = !is_main_video(shelf, &c.mv.from)
                && coming.get(&path_key(&c.mv.to)) == Some(&c.mv.hash);
            if same {
                plan.duplicates.push(Placed {
                    item_uid: c.mv.item_uid.clone(),
                    hash: c.mv.hash,
                    path: c.mv.from.clone(),
                });
            } else {
                coming.entry(path_key(&c.mv.to)).or_insert(c.mv.hash);
            }
            !same
        });
    }

    // Targets the move must not reach (review O7, O9): through a link or junction (the
    // file would leave the library), into a nested library or a folder the scan rules
    // leave out (it would go missing), past a file in the way, or too long a path.
    let filter = crate::scan::walk::Filter::new(&config.scan)?;
    let mut unsafe_targets = TargetCheck::new(root, &filter);
    let mut pre_blocked: HashSet<String> = HashSet::new();
    for c in &candidates {
        if let Some(reason) = unsafe_targets.problem(&c.mv.to) {
            pre_blocked.insert(c.mv.item_uid.clone());
            plan.collisions.push(Collision {
                to: c.mv.to.clone(),
                items: vec![c.mv.item_uid.clone()],
                reason,
            });
        }
    }
    // What was left behind never stands in its movie's way: it takes the next free name,
    // or stays when there is no place for it.
    for mut mv in late {
        let wanted = mv.to.clone();
        let mut n = 1;
        let same = loop {
            let there = coming.get(&path_key(&mv.to)).copied();
            if there == Some(mv.hash) || (there.is_none() && holds(catalog, &mv.to, &mv.hash)?) {
                break true;
            }
            if there.is_none() && !path_taken(root, &mv.to) {
                break false;
            }
            n += 1;
            mv.to = numbered(&wanted, n);
        };
        if same {
            plan.duplicates.push(Placed {
                item_uid: mv.item_uid,
                hash: mv.hash,
                path: mv.from,
            });
        } else if unsafe_targets.problem(&mv.to).is_none() {
            coming.insert(path_key(&mv.to), mv.hash);
            candidates.push(Candidate {
                mv,
                exists_on_disk: false,
            });
        }
    }
    let blocked = find_collisions(
        &candidates,
        &plan.unchanged,
        &plan.duplicates,
        &mut plan.collisions,
        pre_blocked,
    );
    for item in &mut plan.items {
        item.blocked = blocked.contains(&item.uid);
    }
    plan.moves = candidates
        .into_iter()
        .map(|c| c.mv)
        .filter(|m| !blocked.contains(&m.item_uid))
        .collect();
    plan.moves
        .sort_by(|a, b| path_key(&a.to).cmp(&path_key(&b.to)).then(a.to.cmp(&b.to)));
    plan.unchanged.retain(|p| !blocked.contains(&p.item_uid));
    plan.unchanged.sort_by(|a, b| a.path.cmp(&b.path));
    plan.duplicates.sort_by(|a, b| a.path.cmp(&b.path));
    plan.collisions.sort_by(|a, b| a.to.cmp(&b.to));

    let mut folders = BTreeSet::new();
    let mut seen = HashSet::new();
    for mv in &plan.moves {
        let mut dir = parent_of(&mv.to);
        while !dir.is_empty() && seen.insert(path_key(dir)) {
            if !fsops::long_path(&fsops::abs_path(root, dir)).is_dir() {
                folders.insert(dir.to_owned());
            }
            dir = parent_of(dir);
        }
    }
    plan.new_folders = folders.into_iter().collect();
    Ok(plan)
}

/// Spells target folders the way they already exist on disk (or as an earlier move of
/// the same plan spells them), matching case-insensitively after NFC like
/// [`path_key`]. Without it a template saying `Image/Saga` next to an existing
/// `image/saga` would file into `image/saga` on a case-insensitive volume while the
/// catalog says `Image/Saga`, and the next plan would never settle.
struct FolderSpelling<'a> {
    root: &'a Roots,
    /// Listing of each resolved folder: `path_key(name)` → names (NFC) of subfolders.
    listings: HashMap<String, HashMap<String, Vec<String>>>,
    /// Folders this plan creates: `path_key(path)` → spelling.
    planned: HashMap<String, String>,
}

impl<'a> FolderSpelling<'a> {
    fn new(root: &'a Roots) -> FolderSpelling<'a> {
        FolderSpelling {
            root,
            listings: HashMap::new(),
            planned: HashMap::new(),
        }
    }

    fn subfolders(&mut self, dir: &str) -> &HashMap<String, Vec<String>> {
        let root = self.root;
        self.listings.entry(dir.to_owned()).or_insert_with(|| {
            let mut out: HashMap<String, Vec<String>> = HashMap::new();
            let abs = fsops::long_path(&fsops::abs_path(root, dir));
            if let Ok(entries) = std::fs::read_dir(abs) {
                for entry in entries.flatten() {
                    if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                        continue;
                    }
                    let name: String = entry.file_name().to_string_lossy().nfc().collect();
                    out.entry(path_key(&name)).or_default().push(name);
                }
            }
            for names in out.values_mut() {
                names.sort();
            }
            out
        })
    }

    /// `rel` with every folder segment spelled as on disk (or as planned).
    fn resolve(&mut self, rel: &str) -> String {
        let Some((dirs, file)) = rel.rsplit_once('/') else {
            return rel.to_owned();
        };
        let (prefix, inside) = folders::split(dirs);
        let mut resolved = prefix.to_owned();
        let mut on_disk = true;
        for segment in inside.split('/').filter(|s| !s.is_empty()) {
            let wanted: String = segment.nfc().collect();
            let existing = if on_disk {
                let names = self.subfolders(&resolved).get(&path_key(&wanted)).cloned();
                names.map(|names| {
                    if names.contains(&wanted) {
                        wanted.clone()
                    } else {
                        names[0].clone()
                    }
                })
            } else {
                None
            };
            let next = |name: &str| {
                if resolved.is_empty() {
                    name.to_owned()
                } else {
                    format!("{resolved}/{name}")
                }
            };
            resolved = match existing {
                Some(name) => next(&name),
                None => {
                    on_disk = false;
                    let path = next(&wanted);
                    self.planned.entry(path_key(&path)).or_insert(path).clone()
                }
            };
        }
        format!("{resolved}/{file}")
    }
}

/// Checks target paths against what is on disk (see [`TargetCheck::problem`]), caching
/// per folder.
struct TargetCheck<'a> {
    root: &'a Roots,
    filter: &'a crate::scan::walk::Filter,
    /// Relative folder → its problem, if any.
    folders: HashMap<String, Option<String>>,
}

impl<'a> TargetCheck<'a> {
    fn new(root: &'a Roots, filter: &'a crate::scan::walk::Filter) -> TargetCheck<'a> {
        TargetCheck {
            root,
            filter,
            folders: HashMap::new(),
        }
    }

    /// The existing folder `dir` (relative) is a link or junction, or a file.
    fn folder_problem(&mut self, dir: &str) -> Option<String> {
        if let Some(known) = self.folders.get(dir) {
            return known.clone();
        }
        let problem =
            match std::fs::symlink_metadata(fsops::long_path(&fsops::abs_path(self.root, dir))) {
                Err(_) => None,
                Ok(m) if m.file_type().is_symlink() => Some(format!(
                    "{dir} is a link to another place; files moved there would leave the library"
                )),
                Ok(m) if !m.is_dir() => Some(format!("{dir} is a file, not a folder")),
                Ok(_) => None,
            };
        self.folders.insert(dir.to_owned(), problem.clone());
        problem
    }

    /// Why the file must not be moved to `to`, if it must not.
    fn problem(&mut self, to: &str) -> Option<String> {
        // The additional folder itself is where the user said it is.
        let (prefix, inside) = folders::split(parent_of(to));
        let mut dir = prefix.to_owned();
        for segment in inside.split('/').filter(|s| !s.is_empty()) {
            if !dir.is_empty() {
                dir.push('/');
            }
            dir.push_str(segment);
            if let Some(problem) = self.folder_problem(&dir) {
                return Some(problem);
            }
        }
        if crate::scan::walk::excluded(self.root, self.filter, to) {
            return Some(
                "the scan settings leave this path out of the library (an ignored folder \
                 or a library inside the library)"
                    .into(),
            );
        }
        if fsops::path_too_long(&fsops::abs_path(self.root, to)) {
            return Some("the path would be too long for this computer".into());
        }
        None
    }
}

/// Whether something already exists at `rel` on disk (case-insensitively on the usual
/// filesystems, as the OS sees it).
fn path_taken(root: &Roots, rel: &str) -> bool {
    std::fs::symlink_metadata(fsops::long_path(&fsops::abs_path(root, rel))).is_ok()
}

/// Mark items whose moves cannot happen; repeated until stable, since excluding an
/// item keeps its files in place, which may block others.
fn find_collisions(
    candidates: &[Candidate],
    unchanged: &[Placed],
    duplicates: &[Placed],
    collisions: &mut Vec<Collision>,
    mut blocked: HashSet<String>,
) -> HashSet<String> {
    let staying: HashMap<String, &str> = unchanged
        .iter()
        .chain(duplicates)
        .map(|p| (path_key(&p.path), p.item_uid.as_str()))
        .collect();
    let mut reported: HashSet<(String, String)> = HashSet::new();
    let mut report =
        |collisions: &mut Vec<Collision>, to: &str, items: Vec<String>, reason: &str| {
            if reported.insert((path_key(to), reason.to_owned())) {
                collisions.push(Collision {
                    to: to.to_owned(),
                    items,
                    reason: reason.to_owned(),
                });
            }
        };
    loop {
        let before = blocked.len();
        let active: Vec<&Candidate> = candidates
            .iter()
            .filter(|c| !blocked.contains(&c.mv.item_uid))
            .collect();
        let leaving: HashSet<String> = active.iter().map(|c| path_key(&c.mv.from)).collect();
        let mut by_target: HashMap<String, Vec<&Candidate>> = HashMap::new();
        for c in &active {
            by_target.entry(path_key(&c.mv.to)).or_default().push(c);
        }
        let mut keys: Vec<&String> = by_target.keys().collect();
        keys.sort();
        for key in keys {
            let group = &by_target[key];
            let to = group[0].mv.to.as_str();
            if group.len() > 1 {
                let mut items: Vec<String> = group.iter().map(|c| c.mv.item_uid.clone()).collect();
                items.sort();
                items.dedup();
                blocked.extend(items.iter().cloned());
                report(collisions, to, items, "several files would get this name");
                continue;
            }
            let c = group[0];
            let own = path_key(&c.mv.from) == *key;
            if let Some(owner) = staying.get(key) {
                blocked.insert(c.mv.item_uid.clone());
                let mut items = vec![c.mv.item_uid.clone()];
                if *owner != c.mv.item_uid {
                    items.push((*owner).to_owned());
                }
                report(collisions, to, items, "another file stays at this path");
            } else if c.exists_on_disk && !own && !leaving.contains(key) {
                blocked.insert(c.mv.item_uid.clone());
                report(
                    collisions,
                    to,
                    vec![c.mv.item_uid.clone()],
                    "a file already exists at this path",
                );
            }
        }
        if blocked.len() == before {
            return blocked;
        }
    }
}

/// `20261121-153012-1a2b3c4d`: sortable by creation time, unique.
pub(crate) fn new_plan_id() -> String {
    let now = crate::journal::unix_now();
    let (date, time) = crate::journal::utc_parts(now);
    let random = uuid::Uuid::new_v4().simple().to_string();
    format!("{date}-{time}-{}", &random[..8])
}

/// A step of applying a plan: a move, possibly to or from a temporary name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Step {
    pub mv: Move,
    pub temp: bool,
}

/// Order the moves so no move targets a path another pending move still has to vacate.
/// Case-only renames and cycles (A↔B) go through a temporary name in the source folder.
pub(crate) fn order_steps(plan_id: &str, moves: &[Move]) -> Vec<Step> {
    let mut pending: Vec<Move> = moves.to_vec();
    let mut sources: HashMap<String, usize> = HashMap::new();
    for m in &pending {
        *sources.entry(path_key(&m.from)).or_default() += 1;
    }
    let mut steps = Vec::new();
    let mut temp_counter = 0usize;
    let mut to_temp =
        |m: &mut Move, steps: &mut Vec<Step>, sources: &mut HashMap<String, usize>| {
            temp_counter += 1;
            let short = plan_id.rsplit('-').next().unwrap_or(plan_id);
            let dir = parent_of(&m.from);
            let name = format!(".archivist-{short}-{temp_counter}.tmp");
            let temp = if dir.is_empty() {
                name
            } else {
                format!("{dir}/{name}")
            };
            steps.push(Step {
                mv: Move {
                    to: temp.clone(),
                    ..m.clone()
                },
                temp: true,
            });
            if let Some(n) = sources.get_mut(&path_key(&m.from)) {
                *n -= 1;
            }
            m.from = temp;
            m.from_disk = None;
            *sources.entry(path_key(&m.from)).or_default() += 1;
        };
    // Case-only renames: the target "exists" (it is the file itself). Each goes through
    // a temporary name, and straight on to its target when nothing else still has to
    // leave it, so the two halves are adjacent (cancel waits while a file is parked).
    let mut done = vec![false; pending.len()];
    let mut left = pending.len();
    for (i, m) in pending.iter_mut().enumerate() {
        if path_key(&m.from) == path_key(&m.to) {
            to_temp(m, &mut steps, &mut sources);
            if sources.get(&path_key(&m.to)).copied().unwrap_or(0) == 0 {
                if let Some(n) = sources.get_mut(&path_key(&m.from)) {
                    *n -= 1;
                }
                steps.push(Step {
                    temp: true,
                    mv: m.clone(),
                });
                done[i] = true;
                left -= 1;
            }
        }
    }
    while left > 0 {
        let mut progress = false;
        for i in 0..pending.len() {
            if done[i] {
                continue;
            }
            let target = path_key(&pending[i].to);
            if sources.get(&target).copied().unwrap_or(0) == 0 {
                let m = pending[i].clone();
                if let Some(n) = sources.get_mut(&path_key(&m.from)) {
                    *n -= 1;
                }
                steps.push(Step {
                    temp: crate::filing::is_temp_name(&m.from),
                    mv: m,
                });
                done[i] = true;
                left -= 1;
                progress = true;
            }
        }
        if !progress {
            // A cycle: park the first pending move's file under a temporary name.
            let i = done.iter().position(|d| !d).expect("something is pending");
            to_temp(&mut pending[i], &mut steps, &mut sources);
        }
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mv(from: &str, to: &str) -> Move {
        Move {
            item_uid: from.into(),
            hash: ContentHash([0; 32]),
            from: from.into(),
            from_disk: None,
            to: to.into(),
        }
    }

    fn pairs(steps: &[Step]) -> Vec<(String, String)> {
        steps
            .iter()
            .map(|s| (s.mv.from.clone(), s.mv.to.clone()))
            .collect()
    }

    #[test]
    fn steps_vacate_targets_first() {
        let steps = order_steps("x-y-abc", &[mv("a", "b"), mv("b", "c")]);
        assert_eq!(
            pairs(&steps),
            [("b".into(), "c".into()), ("a".into(), "b".into())]
        );
    }

    #[test]
    fn case_only_renames_and_cycles_use_temp_names() {
        let steps = order_steps("x-y-abc", &[mv("d/A.pdf", "d/a.pdf")]);
        assert_eq!(
            pairs(&steps),
            [
                ("d/A.pdf".into(), "d/.archivist-abc-1.tmp".into()),
                ("d/.archivist-abc-1.tmp".into(), "d/a.pdf".into())
            ]
        );
        assert!(steps.iter().all(|s| s.temp));
        let steps = order_steps("x-y-abc", &[mv("a", "b"), mv("b", "a")]);
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].mv.to, ".archivist-abc-1.tmp");
        assert_eq!(pairs(&steps)[1], ("b".into(), "a".into()));
        assert_eq!(
            pairs(&steps)[2],
            (".archivist-abc-1.tmp".into(), "b".into())
        );
    }

    fn blob(n: u8, paths: &[&str]) -> BlobRow {
        BlobRow {
            hash: ContentHash([n; 32]),
            role: "main".into(),
            locations: paths
                .iter()
                .map(|p| Loc {
                    path: (*p).into(),
                    disk: None,
                    state: "present".into(),
                })
                .collect(),
        }
    }

    fn shared(blobs: &[BlobRow]) -> String {
        let rows: Vec<(&BlobRow, Vec<&Loc>)> = blobs
            .iter()
            .map(|b| (b, b.locations.iter().collect()))
            .collect();
        shared_folder(&rows)
    }

    #[test]
    fn shared_folders() {
        assert_eq!(
            shared(&[blob(1, &["a/b/c.pdf"]), blob(2, &["a/b/Maps/m.png"])]),
            "a/b"
        );
        assert_eq!(shared(&[blob(1, &["a/x.pdf"]), blob(2, &["b/y.pdf"])]), "");
        // A stray copy above, beside or below does not pull the folder up.
        assert_eq!(
            shared(&[
                blob(1, &["Flüche/Fluch.pdf"]),
                blob(2, &["Ä.png", "Flüche/Karten/Ä.png", "Andere/Ä.png"]),
            ]),
            "Flüche"
        );
        // Whole components only: "ab" is not inside "a".
        assert_eq!(shared(&[blob(1, &["a/x"]), blob(2, &["ab/y"])]), "");
    }

    #[test]
    fn folders_of_images_are_named_after_the_item() {
        let t = |text: &str| Template::parse(text).unwrap();
        let folder = |template: &str, target: &str, ext: Option<&str>| {
            image_folder(&t(template), target, ext, "Moebius: Art", Some("product"))
        };
        // Named after the item by the template: that name without the extension.
        assert_eq!(
            folder(
                "{publisher}/{series}/{series} v{volume:02}.{ext}",
                "Image/Saga/Saga v01.jpg",
                Some("jpg")
            ),
            Some("Image/Saga/Saga v01".into())
        );
        // Keeping file names: the item's own folder, or one titled after it.
        assert_eq!(
            folder(
                "{system}/{category}/{product}/{file}",
                "M/Art/Moebius/p1.png",
                Some("png")
            ),
            Some("M/Art/Moebius".into())
        );
        assert_eq!(
            folder("{category}/{file}", "Art/p1.png", Some("png")),
            Some("Art/Moebius - Art".into())
        );
        assert_eq!(
            folder("{file}", "p1.png", Some("png")),
            Some("Moebius - Art".into())
        );
        // The original path keeps the folder as it is.
        assert_eq!(
            folder(
                "_Unsorted/{original_path}",
                "_Unsorted/A/p1.png",
                Some("png")
            ),
            None
        );
    }

    #[test]
    fn relative_paths_never_slice_across_paths() {
        assert_eq!(
            relative_to("Downloads/Comics", "Downloads/Comics/x.cbz"),
            "x.cbz"
        );
        assert_eq!(relative_to("Downloads/Comics", "saga.cbz"), "saga.cbz");
        assert_eq!(
            relative_to("Downloads/Comics", "Downloads/Comicsy/é.cbz"),
            "é.cbz"
        );
        assert_eq!(relative_to("Dö", "Dö/Ä/ü.png"), "Ä/ü.png");
        assert_eq!(relative_to("", "a/b.pdf"), "a/b.pdf");
        assert!(under("a", "a/b") && !under("a", "ab/c") && under("", "x"));
    }
}
