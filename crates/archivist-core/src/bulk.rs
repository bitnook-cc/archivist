//! Tagging many items at once (design §4.2): a selection, everything in a folder of the
//! library, or each subfolder of a folder by its name ("Tag by subfolder", reviewed
//! before it is applied). Libraries are laid out in many ways, so nothing here guesses
//! what a folder means: the user says it.
//!
//! - Folders are the library's own folders on disk, from the catalog's file paths
//!   ([`Catalog::folders`]), whether or not Archivist organizes the files.
//! - Tagging by hand gives the user's own tags (`source = 'user'`), like tagging one
//!   item in Details.
//! - A **folder rule** (`tag_rules`) keeps tagging: everything under the folder has
//!   the rule's tag, files added later too. [`crate::tags::sync`] applies the rules
//!   (source [`SOURCE_FOLDER`], above what files and look-ups say); removing a rule
//!   removes its tags, or keeps them as the user's own.

use crate::{
    catalog::Catalog,
    library::Library,
    ontology::{self, normalize::normalize_name},
    tags::{self, ItemTag, SeedIndex, GAME_EDITION, GAME_SYSTEM},
    Error, Result,
};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::LazyLock,
};

/// Tag source of folder rules.
pub const SOURCE_FOLDER: &str = "folder";

/// SQL condition on a location `l` of a blob `b`: in a library of videos, one of several
/// copies of a file that belongs to a video. Every release has the same advert, so where
/// its copies lie says nothing about the movie that has it, and they are no duplicates.
pub(crate) const SHARED_SQL: &str = "(b.role = 'extra'
  AND EXISTS (SELECT 1 FROM node_types WHERE id IN ('movie', 'show') AND hierarchical = 1)
  AND EXISTS (SELECT 1 FROM locations o
              WHERE o.hash = b.hash AND o.path <> l.path AND o.state <> 'excluded'))";

/// Every item's file paths (`item_id`, `path`): its content's locations and its
/// online-only files never read, missing ones included; without the places of shared files ([`SHARED_SQL`]).
pub(crate) static ITEM_PATHS_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "
SELECT b.item_id AS item_id, l.path AS path FROM locations l JOIN blobs b ON b.hash = l.hash
WHERE b.item_id IS NOT NULL AND l.state <> 'excluded' AND NOT {SHARED_SQL}
UNION ALL
SELECT l.item_id AS item_id, l.path AS path FROM locations l
WHERE l.hash IS NULL AND l.item_id IS NOT NULL AND l.state <> 'excluded'"
    )
});

/// SQL condition: `path` is under folder parameter `?{n}` (`''` = the whole library).
pub(crate) fn under_sql(n: usize) -> String {
    format!("(?{n} = '' OR substr(path, 1, length(?{n}) + 1) = ?{n} || '/')")
}

/// A folder as stored: `/`-separated, no slashes at the ends (`D&D/5e`).
pub fn folder_key(folder: &str) -> String {
    folder
        .replace('\\', "/")
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect::<Vec<_>>()
        .join("/")
}

/// Items with a file under `folder` (all items for `""`), by id.
pub(crate) fn items_under(conn: &Connection, folder: &str) -> Result<Vec<i64>> {
    let folder = folder_key(folder);
    let sql = format!(
        "SELECT DISTINCT item_id FROM ({}) WHERE {} ORDER BY item_id",
        *ITEM_PATHS_SQL,
        under_sql(1)
    );
    let ids = conn
        .prepare_cached(&sql)?
        .query_map([&folder], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// A folder of the library holding files (directly or in its subfolders).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FolderInfo {
    /// `/`-separated from the library folder (`D&D/5e`).
    pub path: String,
    /// Items with a file under it.
    pub items: u64,
}

/// What "Tag by subfolder" proposes for one subfolder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SubfolderTag {
    /// The subfolder (`D&D`, or `D&D/5e` under `D&D`).
    pub folder: String,
    /// The proposed value: an existing value or a known spelling the folder's name
    /// matches, else the name itself.
    pub value: String,
    /// Whether `value` is one the library or preset already knows.
    pub known: bool,
    /// Items with a file under the subfolder.
    pub items: u64,
}

/// One folder and the value its items get.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct FolderTag {
    pub folder: String,
    pub value: String,
}

/// What tagging many items did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BulkTagReport {
    /// Items that now have a tag they did not have before.
    pub tagged: usize,
    /// Items the tagging covered.
    pub items: usize,
    /// Folder rules added.
    pub rules: usize,
}

/// A folder rule, as listed in Settings › Tags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TagRule {
    pub id: i64,
    pub folder: String,
    pub facet: String,
    /// The tag value's id and name.
    pub node: i64,
    pub value: String,
    /// Items under the folder now.
    pub items: u64,
}

/// A tag the items of a selection have, and on how many of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelectionTag {
    pub id: i64,
    pub facet: String,
    pub name: String,
    pub count: u64,
}

fn item_ids(conn: &Connection, uids: &[String]) -> Result<Vec<i64>> {
    let mut ids: Vec<i64> = uids
        .iter()
        .map(|uid| tags::item_id(conn, uid))
        .collect::<Result<_>>()?;
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

impl Catalog {
    /// Every folder of the library that holds an item's file, with how many items are
    /// under it, by path.
    pub fn folders(&self) -> Result<Vec<FolderInfo>> {
        let mut under: HashMap<String, HashSet<i64>> = HashMap::new();
        let mut stmt = self.conn().prepare_cached(&ITEM_PATHS_SQL)?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let item: i64 = r.get(0)?;
            let path: String = r.get(1)?;
            let mut end = 0;
            while let Some(i) = path[end..].find('/') {
                end += i;
                under
                    .entry(path[..end].to_owned())
                    .or_default()
                    .insert(item);
                end += 1;
            }
        }
        let mut out: Vec<FolderInfo> = under
            .into_iter()
            .map(|(path, items)| FolderInfo {
                path,
                items: items.len() as u64,
            })
            .collect();
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    /// The tags the items `uids` have, and on how many of them, most common first.
    pub fn selection_tags(&self, uids: &[String]) -> Result<Vec<SelectionTag>> {
        let conn = self.conn();
        let ids = item_ids(conn, uids)?;
        let json = serde_json::to_string(&ids).expect("ids serialize");
        let rows = conn
            .prepare_cached(
                "SELECT n.id, n.type_id, n.name, count(DISTINCT t.item_id) FROM item_tags t
                 JOIN nodes n ON n.id = t.node_id
                 JOIN node_types ty ON ty.id = n.type_id AND ty.facet = 1
                   AND ty.hierarchical = 0
                 WHERE t.state = 'applied' AND t.item_id IN (SELECT value FROM json_each(?1))
                 GROUP BY n.id ORDER BY 4 DESC, ty.position, n.sort_name, n.id",
            )?
            .query_map([json], |r| {
                Ok(SelectionTag {
                    id: r.get(0)?,
                    facet: r.get(1)?,
                    name: r.get(2)?,
                    count: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// What "Tag by subfolder" proposes for each folder directly in `folder` (the
    /// library folder for `""`) and tag group `facet`: the value its name matches (an
    /// existing value, a spelling the preset knows; an edition is named with its
    /// system, "D&D 5e", when the folder above names one), else the name itself.
    pub fn subfolder_tags(
        &self,
        folder: &str,
        facet: &str,
        seed: &BTreeMap<String, Vec<crate::preset::SeedNode>>,
    ) -> Result<Vec<SubfolderTag>> {
        let conn = self.conn();
        tags::require_active(conn, facet)?;
        let folder = folder_key(folder);
        let seeds = SeedIndex::new(seed);
        let prefix = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        let parent_system = folder
            .rsplit('/')
            .next()
            .filter(|n| !n.is_empty())
            .and_then(|n| known_value(conn, &seeds, GAME_SYSTEM, n).ok().flatten());
        let mut out = Vec::new();
        for f in self.folders()? {
            let Some(rest) = f.path.strip_prefix(&prefix) else {
                continue;
            };
            // An additional folder of the library is a place, not a value.
            if rest.is_empty() || rest.contains('/') || crate::folders::inner(&f.path).is_empty() {
                continue;
            }
            let (value, known) = match known_value(conn, &seeds, facet, rest)? {
                Some(v) => (v, true),
                None => (folder_name_value(rest), false),
            };
            let value = match (&parent_system, facet) {
                (Some(system), GAME_EDITION)
                    if !normalize_name(&value).starts_with(&normalize_name(system)) =>
                {
                    format!("{system} {value}")
                }
                _ => value,
            };
            out.push(SubfolderTag {
                folder: f.path,
                value,
                known,
                items: f.items,
            });
        }
        Ok(out)
    }

    /// The folder rules, by folder then value.
    pub fn tag_rules(&self) -> Result<Vec<TagRule>> {
        let conn = self.conn();
        let rules: Vec<(i64, String, String, i64, String)> = conn
            .prepare_cached(
                "SELECT r.id, r.folder, n.type_id, n.id, n.name FROM tag_rules r
                 JOIN nodes n ON n.id = r.node_id ORDER BY r.folder, n.type_id, n.sort_name",
            )?
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        rules
            .into_iter()
            .map(|(id, folder, facet, node, value)| {
                let items = items_under(conn, &folder)?.len() as u64;
                Ok(TagRule {
                    id,
                    folder,
                    facet,
                    node,
                    value,
                    items,
                })
            })
            .collect()
    }
}

/// The value of `facet` that `name` names: an existing value (name or alias), else a
/// preset spelling (for the game system, the preset's systems too).
fn known_value(
    conn: &Connection,
    seeds: &SeedIndex,
    facet: &str,
    name: &str,
) -> Result<Option<String>> {
    if let Some(id) = ontology::find_value(conn, facet, name)? {
        let value: String =
            conn.query_row("SELECT name FROM nodes WHERE id = ?1", [id], |r| r.get(0))?;
        return Ok(Some(value));
    }
    let norm = normalize_name(name);
    let seeded = seeds.get(facet, &norm).or_else(|| {
        (facet == GAME_SYSTEM)
            .then(|| seeds.get("system", &norm))
            .flatten()
    });
    Ok(seeded.map(|(n, _)| n.clone()))
}

/// A folder name as a tag value: underscores as spaces, spaces collapsed.
fn folder_name_value(name: &str) -> String {
    name.replace('_', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl Library {
    /// Tag the items `uids` with value `name` of `facet` as the user (a type replaces
    /// each item's type).
    pub fn items_tag_add(
        &mut self,
        uids: &[String],
        facet: &str,
        name: &str,
    ) -> Result<(ItemTag, BulkTagReport)> {
        self.ensure_owner()?;
        let seed = self.seed();
        let tx = self.catalog_mut().conn_mut().transaction()?;
        let ids = item_ids(&tx, uids)?;
        let (node, tagged) = tags::add_user_tag(&tx, &ids, facet, name, &seed)?;
        let tag = tags::tag_of(&tx, node, tags::SOURCE_USER)?;
        tx.commit()?;
        Ok((
            tag,
            BulkTagReport {
                tagged,
                items: ids.len(),
                rules: 0,
            },
        ))
    }

    /// Remove tag `node` from the items `uids` as the user; they stay removed. Returns
    /// how many of them had it.
    pub fn items_tag_remove(&mut self, uids: &[String], node: i64) -> Result<usize> {
        self.ensure_owner()?;
        let tx = self.catalog_mut().conn_mut().transaction()?;
        let ids = item_ids(&tx, uids)?;
        let removed = tags::remove_user_tag(&tx, &ids, node)?;
        tx.commit()?;
        Ok(removed)
    }

    /// Tag everything under each folder with its value of `facet` (several folders may
    /// share one). With `keep`, as folder rules, so files added there later get the tag
    /// too; else as the user's own tags.
    pub fn folders_tag(
        &mut self,
        facet: &str,
        folders: &[FolderTag],
        keep: bool,
    ) -> Result<BulkTagReport> {
        self.ensure_owner()?;
        if folders.is_empty() {
            return Ok(BulkTagReport::default());
        }
        let seed = self.seed();
        let tx = self.catalog_mut().conn_mut().transaction()?;
        let mut report = BulkTagReport::default();
        let mut covered: HashSet<i64> = HashSet::new();
        for f in folders {
            let folder = folder_key(&f.folder);
            let items = items_under(&tx, &folder)?;
            covered.extend(&items);
            if keep {
                let node = tags::user_node(&tx, facet, &f.value, &seed)?;
                report.rules += tx.execute(
                    "INSERT OR IGNORE INTO tag_rules(folder, node_id, created)
                     VALUES (?1, ?2, ?3)",
                    params![folder, node, crate::journal::unix_now()],
                )?;
            } else {
                report.tagged += tags::add_user_tag(&tx, &items, facet, &f.value, &seed)?.1;
            }
        }
        let mut covered: Vec<i64> = covered.into_iter().collect();
        covered.sort_unstable();
        report.items = covered.len();
        if keep {
            report.tagged = tags::sync(&tx, &seed, Some(&covered))?.added;
            ontology::bump_rev(&tx)?;
        }
        tx.commit()?;
        Ok(report)
    }

    /// Remove folder rule `id`. Its tags go with it unless `keep_tags`, which makes
    /// them the user's own. Returns how many items had the rule's tag.
    pub fn tag_rule_remove(&mut self, id: i64, keep_tags: bool) -> Result<usize> {
        self.ensure_owner()?;
        let seed = self.seed();
        let tx = self.catalog_mut().conn_mut().transaction()?;
        let Some((folder, node)): Option<(String, i64)> =
            rusqlite::OptionalExtension::optional(tx.query_row(
                "SELECT folder, node_id FROM tag_rules WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            ))?
        else {
            return Err(Error::Conflict("that folder rule no longer exists".into()));
        };
        let items = items_under(&tx, &folder)?;
        let json = serde_json::to_string(&items).expect("ids serialize");
        let had: i64 = tx.query_row(
            "SELECT count(*) FROM item_tags WHERE node_id = ?1 AND source = ?2
               AND state = 'applied' AND item_id IN (SELECT value FROM json_each(?3))",
            params![node, SOURCE_FOLDER, json],
            |r| r.get(0),
        )?;
        if keep_tags {
            tx.execute(
                "UPDATE item_tags SET source = 'user' WHERE node_id = ?1 AND source = ?2
                   AND item_id IN (SELECT value FROM json_each(?3))",
                params![node, SOURCE_FOLDER, json],
            )?;
        }
        tx.execute("DELETE FROM tag_rules WHERE id = ?1", [id])?;
        tags::sync(&tx, &seed, Some(&items))?;
        ontology::bump_rev(&tx)?;
        tx.commit()?;
        Ok(usize::try_from(had).unwrap_or(0))
    }
}
