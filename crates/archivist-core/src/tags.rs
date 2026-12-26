//! Tags grouped by facet (design §4.2): labels that describe items and filter the
//! library (Horror, Grant Morrison, Vertigo), many per item and shared across items.
//!
//! - A **facet** (a tag group; the app says "tags" and shows the label as a heading)
//!   is a node type with `node_types.facet = 1` that is not a node level
//!   (`hierarchical = 0`). Presets define their facets (`[[facets]]`); they are added
//!   to a library's catalog once ([`seed_facets`]), and the user may add, rename and
//!   remove groups afterwards. A facet whose id is a node level (comics `publisher`,
//!   books `author`) is inactive while it is one.
//! - A **tag** is an `item_tags` row pointing at a top-level node of the facet's type,
//!   with its `source` and `state`. Values are matched like the rest of the ontology:
//!   normalized names and aliases, then the preset's `seed.<facet>` spellings
//!   (`Sci-Fi` = `Science Fiction`); a merge makes the old name an alias.
//! - **Applying.** [`sync`] turns the stored signals into tags: what the file itself
//!   says (ComicInfo, EPUB OPF, PDF info, the file name) and what look-ups answered
//!   (`provider:<id>`, labelled with the source). The strongest source names the row
//!   (user, then embedded metadata, PDF info, the file name, look-ups).
//! - **User edits win.** A tag the user added (`source = 'user'`) is never removed by
//!   [`sync`]; one the user removed stays as a tombstone (`state = 'removed'`), so no
//!   re-analysis or look-up adds it again. Removing everything from one source
//!   ([`remove_source`]) leaves tombstones too.
//! - **Decade** ([`DECADE`]) is derived from the item's release year (its `year`
//!   field, else the suggested one) when queried; nothing is stored per item.

use crate::{
    catalog::{refresh_fts, Catalog},
    ontology::{self, normalize::normalize_name, CONFIRMED, PROPOSED},
    preset::{FacetDef, SeedNode},
    Error, Result,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

/// The derived facet: decades of the release year ("1990s").
pub const DECADE: &str = "decade";
/// Label of [`DECADE`].
pub const DECADE_LABEL: &str = "Decade";
/// The closed tag group of item types ("Adventure", "Map"; `[types]` in
/// `library.toml`): only the library's types are applied, and an item has at most one
/// (the strongest source's; the user's own choice always wins).
pub const TYPE: &str = "type";
/// Label of [`TYPE`].
pub const TYPE_LABEL: &str = "Type";
/// `item_tags.source` of tags the user added.
pub const SOURCE_USER: &str = "user";
/// `item_tags.state` of a tag on the item.
pub const APPLIED: &str = "applied";
/// `item_tags.state` of a tag the user removed (a tombstone).
pub const REMOVED: &str = "removed";
/// `meta` key: the preset's facets were added to this catalog.
const META_FACETS_SEEDED: &str = "facets_seeded";
/// Look-up tags below this confidence are not applied.
const MIN_PROVIDER_CONFIDENCE: f64 = 0.5;
/// Longest tag value kept (characters).
const MAX_VALUE_CHARS: usize = 120;

/// A tag on an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemTag {
    /// The tag value (an ontology node).
    pub id: i64,
    /// Facet (node type) id.
    pub facet: String,
    pub name: String,
    /// Where it came from: `comicinfo` | `opf` | `pdfinfo` | `filename` |
    /// `provider:<id>` | `user`.
    pub source: String,
}

/// A tag group with its use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FacetInfo {
    pub id: String,
    pub label: String,
    /// Distinct values applied to some item.
    pub values: u64,
    /// Items with at least one applied tag of the group.
    pub items: u64,
    /// Used as a folder level (`schema.tag_levels`).
    pub folder_level: bool,
    /// Computed ([`DECADE`]), not editable.
    pub derived: bool,
}

/// A value of a facet and the number of items it is applied to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TagValue {
    pub id: i64,
    pub name: String,
    pub count: u64,
}

/// What [`sync`] changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TagSyncReport {
    pub added: usize,
    pub removed: usize,
    /// Items whose tags changed.
    pub items: usize,
}

fn unix_now() -> i64 {
    crate::journal::unix_now()
}

/// Add a preset's facets to the catalog, once per catalog (later the user owns them:
/// a removed group does not come back). A facet that is a node type already (a level)
/// is marked as one and stays inactive while it is a level.
pub(crate) fn seed_facets(conn: &Connection, defs: &[FacetDef]) -> Result<()> {
    let seeded: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [META_FACETS_SEEDED],
            |r| r.get(0),
        )
        .optional()?;
    // The groups added before (by id; "1": before they were listed, so a group the
    // preset gained since, Topics, arrives, and one the user removed comes back once).
    let done: HashSet<String> = match seeded.as_deref() {
        None | Some("1") => HashSet::new(),
        Some(list) => serde_json::from_str(list).unwrap_or_default(),
    };
    let first = seeded.is_none();
    let mut position: i64 = conn.query_row(
        "SELECT coalesce(max(position), -1) + 1 FROM node_types WHERE facet = 1",
        [],
        |r| r.get(0),
    )?;
    for (index, def) in defs.iter().enumerate() {
        if done.contains(&def.id) {
            continue;
        }
        if first {
            conn.execute(
                "INSERT INTO node_types(id, label, parent_type, hierarchical, facet, position)
                 VALUES (?1, ?2, NULL, 0, 1, ?3)
                 ON CONFLICT(id) DO UPDATE SET facet = 1, position = excluded.position,
                   label = excluded.label",
                params![def.id, def.label, index as i64],
            )?;
        } else {
            // Later: only groups this catalog does not have, after the others; a group
            // the user renamed keeps its name.
            let added = conn.execute(
                "INSERT INTO node_types(id, label, parent_type, hierarchical, facet, position)
                 VALUES (?1, ?2, NULL, 0, 1, ?3) ON CONFLICT(id) DO NOTHING",
                params![def.id, def.label, position],
            )?;
            position += i64::try_from(added).unwrap_or(0);
        }
    }
    let mut ids: Vec<String> = done
        .into_iter()
        .chain(defs.iter().map(|d| d.id.clone()))
        .collect();
    ids.sort();
    ids.dedup();
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![
            META_FACETS_SEEDED,
            serde_json::to_string(&ids).expect("ids serialize")
        ],
    )?;
    Ok(())
}

/// The [`TYPE`] group exists while the library has types (first among the groups).
pub(crate) fn ensure_type_facet(conn: &Connection, has_types: bool) -> Result<()> {
    if has_types {
        conn.execute(
            "INSERT INTO node_types(id, label, parent_type, hierarchical, facet, position)
             VALUES (?1, ?2, NULL, 0, 1, -1)
             ON CONFLICT(id) DO UPDATE SET facet = 1, hierarchical = 0",
            params![TYPE, TYPE_LABEL],
        )?;
    }
    Ok(())
}

/// Tag groups of the ttrpg preset that only people (by hand, by folder or rule, see
/// [`crate::bulk`]) and providers fill: an item's game system and its edition ("D&D 5e").
pub const GAME_SYSTEM: &str = "game_system";
pub const GAME_EDITION: &str = "game_edition";

/// The tag group libraries had before item types ("Product type"): its tags become
/// types and the group goes, so the same values don't show twice.
pub const PRODUCT_TYPE: &str = "product_type";

/// Fold the old "Product type" group into Type (once types exist): each item's product
/// type that is one of the library's types (`types`: the `seed.type` vocabulary, see
/// [`seed_types`]) becomes its type, unless it has one already; then the group, its
/// values and its other tags are deleted. Nothing to do when there is no such group.
pub(crate) fn fold_product_type(conn: &Connection, types: &[SeedNode]) -> Result<()> {
    if types.is_empty() || !is_facet(conn, PRODUCT_TYPE)? {
        return Ok(());
    }
    let index = SeedIndex::new(&BTreeMap::from([(TYPE.to_owned(), types.to_vec())]));
    let rows: Vec<(i64, String, String, String, i64)> = conn
        .prepare(
            "SELECT t.item_id, n.name, t.source, t.state, t.added FROM item_tags t
             JOIN nodes n ON n.id = t.node_id
             WHERE n.type_id = ?1 ORDER BY t.item_id, t.source <> 'user', t.added, n.id",
        )?
        .query_map([PRODUCT_TYPE], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let typed: HashSet<i64> = conn
        .prepare(
            "SELECT t.item_id FROM item_tags t JOIN nodes n ON n.id = t.node_id
             WHERE n.type_id = ?1",
        )?
        .query_map([TYPE], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let items: HashSet<i64> = rows.iter().map(|r| r.0).collect();
    let mut done: HashSet<i64> = typed;
    for (item, value, source, state, added) in rows {
        if state != APPLIED || done.contains(&item) {
            continue;
        }
        let Some((name, _)) = index.get(TYPE, &normalize_name(&value)).cloned() else {
            continue;
        };
        let node = match ontology::find_value(conn, TYPE, &name)? {
            Some(id) => id,
            None => ontology::insert_node(conn, TYPE, &name, CONFIRMED)?,
        };
        conn.execute(
            "INSERT OR IGNORE INTO item_tags(item_id, node_id, source, state, added)
             VALUES (?1, ?2, ?3, 'applied', ?4)",
            params![item, node, source, added],
        )?;
        done.insert(item);
    }
    conn.execute(
        "DELETE FROM item_tags WHERE node_id IN (SELECT id FROM nodes WHERE type_id = ?1)",
        [PRODUCT_TYPE],
    )?;
    conn.execute(
        "DELETE FROM node_rejections WHERE type_id = ?1",
        [PRODUCT_TYPE],
    )?;
    conn.execute("DELETE FROM nodes WHERE type_id = ?1", [PRODUCT_TYPE])?;
    conn.execute("DELETE FROM node_types WHERE id = ?1", [PRODUCT_TYPE])?;
    let mut items: Vec<i64> = items.into_iter().collect();
    items.sort_unstable();
    refresh_fts(conn, items)?;
    ontology::bump_rev(conn)?;
    Ok(())
}

/// The library's types as the `seed.type` vocabulary: the preset's spellings of a type
/// it knows, and every type's plural ("Maps" is a Map). Types the library does not list
/// are dropped, so nothing outside the list is ever applied.
pub fn seed_types(seed: &mut BTreeMap<String, Vec<SeedNode>>, types: &[String]) {
    let known = seed.remove(TYPE).unwrap_or_default();
    if types.is_empty() {
        return;
    }
    let nodes = types
        .iter()
        .map(|name| {
            let mut node = known
                .iter()
                .find(|n| n.name.eq_ignore_ascii_case(name))
                .cloned()
                .unwrap_or_default();
            node.name.clone_from(name);
            let plural = plural(name);
            if !plural.eq_ignore_ascii_case(name)
                && !node.aliases.iter().any(|a| a.eq_ignore_ascii_case(&plural))
            {
                node.aliases.push(plural);
            }
            node
        })
        .collect();
    seed.insert(TYPE.to_owned(), nodes);
}

/// The English plural of a type name's last word ("Map" → "Maps", "Bestiary" →
/// "Bestiaries", "Character option" → "Character options").
pub fn plural(name: &str) -> String {
    let lower = name.to_lowercase();
    let consonant_y = lower.ends_with('y')
        && !lower
            .chars()
            .rev()
            .nth(1)
            .is_some_and(|c| "aeiou".contains(c));
    if consonant_y {
        format!("{}ies", &name[..name.len() - 1])
    } else if ["s", "x", "z", "ch", "sh"]
        .iter()
        .any(|e| lower.ends_with(e))
    {
        format!("{name}es")
    } else {
        format!("{name}s")
    }
}

/// Whether `id` is a tag group of this catalog (active or not).
pub(crate) fn is_facet(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM node_types WHERE id = ?1 AND facet = 1")?
        .exists([id])?)
}

/// Active facets (tag groups that are not node levels), in display order.
pub(crate) fn active_facets(conn: &Connection) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, label FROM node_types WHERE facet = 1 AND hierarchical = 0
         ORDER BY position, label COLLATE NOCASE, id",
    )?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn active_facet_ids(conn: &Connection) -> Result<HashSet<String>> {
    Ok(active_facets(conn)?.into_iter().map(|(id, _)| id).collect())
}

pub(crate) fn require_active(conn: &Connection, facet: &str) -> Result<()> {
    if active_facet_ids(conn)?.contains(facet) {
        Ok(())
    } else {
        Err(Error::InvalidOntology(format!(
            "'{facet}' is not a tag group of this library"
        )))
    }
}

/// "1990s" for 1990.
pub fn decade_name(decade: i64) -> String {
    format!("{decade}s")
}

/// Rank of a tag source: lower is stronger (user, embedded metadata, PDF info, the
/// file name, look-ups).
pub fn source_rank(source: &str) -> u8 {
    match source {
        SOURCE_USER | crate::bulk::SOURCE_FOLDER => 0,
        "comicinfo" | "opf" | "nfo" => 1,
        "pdfinfo" => 2,
        "filename" => 3,
        s if s.starts_with(crate::analyze::PROVIDER_PREFIX) => 4,
        _ => 5,
    }
}

// ---- Values ---------------------------------------------------------------------

/// ISO 639-1 codes (and a few 639-2 ones) → language names.
const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("eng", "English"),
    ("de", "German"),
    ("deu", "German"),
    ("ger", "German"),
    ("fr", "French"),
    ("fra", "French"),
    ("fre", "French"),
    ("es", "Spanish"),
    ("spa", "Spanish"),
    ("it", "Italian"),
    ("ita", "Italian"),
    ("pt", "Portuguese"),
    ("por", "Portuguese"),
    ("nl", "Dutch"),
    ("nld", "Dutch"),
    ("ja", "Japanese"),
    ("jpn", "Japanese"),
    ("ko", "Korean"),
    ("kor", "Korean"),
    ("zh", "Chinese"),
    ("zho", "Chinese"),
    ("chi", "Chinese"),
    ("ru", "Russian"),
    ("rus", "Russian"),
    ("pl", "Polish"),
    ("pol", "Polish"),
    ("sv", "Swedish"),
    ("swe", "Swedish"),
    ("da", "Danish"),
    ("dan", "Danish"),
    ("no", "Norwegian"),
    ("nb", "Norwegian"),
    ("nor", "Norwegian"),
    ("fi", "Finnish"),
    ("fin", "Finnish"),
    ("cs", "Czech"),
    ("ces", "Czech"),
    ("hu", "Hungarian"),
    ("tr", "Turkish"),
    ("el", "Greek"),
    ("ar", "Arabic"),
    ("he", "Hebrew"),
    ("hi", "Hindi"),
    ("id", "Indonesian"),
    ("uk", "Ukrainian"),
    ("ca", "Catalan"),
    ("la", "Latin"),
];

/// A language code or name as a language name (`en-GB` → English, `fr` → French);
/// unknown codes are kept upper-cased, names as given.
pub fn language_name(text: &str) -> String {
    let text = text.trim();
    let code = text
        .split(['-', '_'])
        .next()
        .unwrap_or(text)
        .to_ascii_lowercase();
    if let Some((_, name)) = LANGUAGES.iter().find(|(c, _)| *c == code) {
        return (*name).to_owned();
    }
    if text.len() <= 3 && text.chars().all(|c| c.is_ascii_alphabetic()) {
        return text.to_ascii_uppercase();
    }
    text.to_owned()
}

/// Values that say nothing.
fn is_junk(norm: &str) -> bool {
    matches!(
        norm,
        "" | "unknown" | "n a" | "na" | "none" | "null" | "nil" | "tbd" | "rating pending"
    )
}

/// Tag groups of people and companies credited with an item.
const CREATOR_FACETS: &[&str] = &["writer", "author", "designer", "artist", "director", "cast"];

/// Tag groups whose values may contain a comma ("Robert Downey, Jr.", "The Good, the Bad
/// and the Ugly Collection"): one value per signal, never a list.
const WHOLE_FACETS: &[&str] = &["director", "cast", "collection", "studio", "network"];

/// What file metadata puts where a name belongs but is not one ("Owner").
const NOT_NAMES: &[&str] = &[
    "owner",
    "user",
    "admin",
    "administrator",
    "author",
    "tournament coordinator",
];

/// A creator's name as file metadata gives it, cleaned: `None` for an email or web
/// address, a copyright line or a placeholder ("Owner"); " et al." and anything after
/// " | " trimmed ("Catalyst Game Labs | www.catalystgamelabs.com").
fn clean_creator(text: &str) -> Option<String> {
    let text = text.split(" | ").next().unwrap_or_default().trim();
    let lower = text.to_lowercase();
    let text = [" et al.", " et al", ", et al."]
        .iter()
        .find_map(|suffix| {
            lower
                .ends_with(suffix)
                .then(|| &text[..text.len() - suffix.len()])
        })
        .unwrap_or(text)
        .trim()
        .trim_end_matches(',');
    let lower = text.to_lowercase();
    let junk = lower.contains('@')
        || lower.contains("http")
        || lower.contains("www.")
        || lower.contains("copyright")
        || lower.contains('©')
        || NOT_NAMES.contains(&normalize_name(text).as_str());
    (!junk && !text.is_empty()).then(|| text.to_owned())
}

/// Whitespace collapsed, clipped, a value written all in lower case title-cased
/// (`horror` → `Horror`); `None` for empty or meaningless values.
fn clean_value(facet: &str, raw: &str) -> Option<String> {
    let text = raw
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let text = if facet == "language" {
        language_name(&text)
    } else if CREATOR_FACETS.contains(&facet) {
        clean_creator(&text)?
    } else {
        text
    };
    let norm = normalize_name(&text);
    if is_junk(&norm) || text.chars().count() > MAX_VALUE_CHARS {
        return None;
    }
    let text = if text.chars().any(char::is_uppercase) || !text.chars().any(char::is_lowercase) {
        text
    } else {
        text.split(' ')
            .map(|word| {
                let mut chars = word.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().chain(chars).collect(),
                    None => String::new(),
                }
            })
            .collect::<Vec<String>>()
            .join(" ")
    };
    Some(text)
}

/// Known spellings per facet from the preset seed: normalized alias → (canonical
/// name, aliases).
#[derive(Debug, Default)]
pub(crate) struct SeedIndex {
    by_facet: HashMap<String, HashMap<String, (String, Vec<String>)>>,
}

impl SeedIndex {
    pub(crate) fn new(seed: &BTreeMap<String, Vec<SeedNode>>) -> SeedIndex {
        let mut by_facet: HashMap<String, HashMap<String, (String, Vec<String>)>> = HashMap::new();
        for (facet, entries) in seed {
            let map = by_facet.entry(facet.clone()).or_default();
            for entry in entries {
                let value = (entry.name.clone(), entry.aliases.clone());
                for spelling in std::iter::once(&entry.name).chain(&entry.aliases) {
                    let key = normalize_name(spelling);
                    if !key.is_empty() {
                        map.entry(key).or_insert_with(|| value.clone());
                    }
                }
            }
        }
        SeedIndex { by_facet }
    }

    pub(crate) fn get(&self, facet: &str, norm: &str) -> Option<&(String, Vec<String>)> {
        self.by_facet.get(facet)?.get(norm)
    }
}

/// Resolves tag values to nodes, creating them (confirmed) when new.
struct Resolver<'a> {
    seeds: &'a SeedIndex,
    cache: HashMap<(String, String), i64>,
    created: usize,
    /// The user names the value: a rejection of it is lifted. Otherwise (tags from
    /// signals) a value the user rejected is not created again (review C31).
    user: bool,
    /// Nodes already confirmed in this pass.
    confirmed: HashSet<i64>,
}

impl Resolver<'_> {
    /// The node of tag value `value` in `facet`, created when new. A value only a
    /// look-up names is created as **proposed** (review P6: a look-up's answer is not
    /// confirmed vocabulary); another source naming it later confirms it. Seed
    /// spellings are confirmed whoever names them.
    fn node(
        &mut self,
        conn: &Connection,
        facet: &str,
        value: &str,
        provider: bool,
    ) -> Result<Option<i64>> {
        let Some(id) = self.node_of(conn, facet, value, provider)? else {
            return Ok(None);
        };
        if !provider && self.confirmed.insert(id) {
            conn.prepare_cached(
                "UPDATE nodes SET status = 'confirmed' WHERE id = ?1 AND status = 'proposed'",
            )?
            .execute([id])?;
        }
        Ok(Some(id))
    }

    fn node_of(
        &mut self,
        conn: &Connection,
        facet: &str,
        value: &str,
        provider: bool,
    ) -> Result<Option<i64>> {
        let Some(value) = clean_value(facet, value) else {
            return Ok(None);
        };
        let norm = normalize_name(&value);
        let key = (facet.to_owned(), norm.clone());
        if let Some(&id) = self.cache.get(&key) {
            return Ok(Some(id));
        }
        let id = match ontology::find_value(conn, facet, &value)? {
            Some(id) => id,
            None if !self.user && self.rejected(conn, facet, &norm)? => return Ok(None),
            None => match self.seeds.get(facet, &norm) {
                Some((name, aliases)) => {
                    let id = match ontology::find_value(conn, facet, name)? {
                        Some(id) => id,
                        None => {
                            self.created += 1;
                            ontology::insert_node(conn, facet, name, CONFIRMED)?
                        }
                    };
                    for alias in aliases {
                        ontology::add_alias(conn, id, alias)?;
                    }
                    id
                }
                None => {
                    self.created += 1;
                    let status = if provider { PROPOSED } else { CONFIRMED };
                    ontology::insert_node(conn, facet, &value, status)?
                }
            },
        };
        if self.user {
            ontology::clear_rejection(conn, facet, &value)?;
        }
        self.cache.insert(key, id);
        Ok(Some(id))
    }

    /// Whether the user rejected this value (or the seed entry it spells).
    fn rejected(&self, conn: &Connection, facet: &str, norm: &str) -> Result<bool> {
        let mut names = vec![norm.to_owned()];
        if let Some((name, aliases)) = self.seeds.get(facet, norm) {
            names.extend(
                std::iter::once(name)
                    .chain(aliases)
                    .map(|n| normalize_name(n)),
            );
        }
        let mut stmt = conn.prepare_cached(
            "SELECT 1 FROM node_rejections WHERE type_id = ?1 AND parent_id = 0 AND alias = ?2",
        )?;
        for name in names {
            if stmt.exists(rusqlite::params![facet, name])? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

// ---- From signals to tags -----------------------------------------------------------

/// Normalized names of known genres (seed spellings and existing genre values): PDF
/// keywords, EPUB subjects and look-up concepts that name one are genres.
fn known_genres(conn: &Connection, seeds: &SeedIndex) -> Result<HashSet<String>> {
    let mut out: HashSet<String> = seeds
        .by_facet
        .get("genre")
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let mut stmt = conn.prepare_cached(
        // Genres the user gave an item, not every value a file once put there (a
        // subject that became a genre would keep itself one).
        "SELECT a.alias FROM node_aliases a JOIN nodes n ON n.id = a.node_id
         WHERE n.type_id = 'genre' AND EXISTS (SELECT 1 FROM item_tags t
           WHERE t.node_id = n.id AND t.source = 'user' AND t.state = 'applied')",
    )?;
    for alias in stmt.query_map([], |r| r.get::<_, String>(0))? {
        out.insert(alias?);
    }
    Ok(out)
}

/// `FICTION / Fantasy / Epic` → `Fantasy` (BISAC-style subject paths name the genre
/// after the top category); other subjects as given.
fn subject_value(subject: &str) -> String {
    let parts: Vec<&str> = subject
        .split(" / ")
        .map(str::trim)
        .filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("general"))
        .collect();
    match parts.as_slice() {
        [_, second, ..] => (*second).to_owned(),
        [only] => (*only).to_owned(),
        [] => subject.trim().to_owned(),
    }
}

/// Facets a signal key feeds, strongest first; the first active one takes the value.
fn facets_for(key: &str) -> &'static [&'static str] {
    match key {
        "genre" => &["genre"],
        "writer" => &["writer", "author", "designer"],
        "author" | "co_author" => &["author", "writer", "designer"],
        "artist" | "illustrator" | "penciller" | "inker" | "colorist" | "cover_artist" => {
            &["artist"]
        }
        "characters" | "character" | "team" => &["characters"],
        "story_arc" | "arc" => &["story_arc"],
        "imprint" => &["imprint"],
        "format" => &["format"],
        "age_rating" => &["age_rating"],
        "language" => &["language"],
        "universe" => &["universe"],
        "publisher" => &["publisher"],
        "designer" => &["designer"],
        "level_range" => &["level_range"],
        "type" | "product_type" => &[TYPE, "product_type"],
        "edition_era" => &["edition_era"],
        GAME_SYSTEM => &[GAME_SYSTEM],
        GAME_EDITION => &[GAME_EDITION],
        _ => &[],
    }
}

/// The tags one signal gives: `(facet, value)`.
fn candidates(
    source: &str,
    key: &str,
    value: &str,
    facets: &HashSet<String>,
    genres: &HashSet<String>,
) -> Vec<(String, String)> {
    let active = |f: &str| facets.contains(f);
    let genre_or = |text: &str, fallback: Option<&str>| -> Option<(String, String)> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        if active("genre") && genres.contains(&normalize_name(text)) {
            return Some(("genre".into(), text.to_owned()));
        }
        let fallback = fallback.filter(|f| active(f))?;
        Some((fallback.to_owned(), text.to_owned()))
    };
    // A PDF's Author is who made the file ("Owner", a login name, "Copyright 2024
    // Paizo Inc."), not a reliable credit: it stays a detail, never a tag.
    if source == "pdfinfo" && facets_for(key).iter().any(|f| CREATOR_FACETS.contains(f)) {
        return Vec::new();
    }
    match key {
        // EPUB subjects: a known genre is a genre; others are subjects (books), topics
        // (TTRPG), or nothing.
        "subject" if source == "opf" => {
            let fallback = ["subjects", "topics"].into_iter().find(|f| active(f));
            genre_or(&subject_value(value), fallback)
                .into_iter()
                .collect()
        }
        // PDF keywords are often noise: only known genres, or subjects.
        "keywords" => value
            .split([',', ';'])
            .filter_map(|k| genre_or(k, Some("subjects")))
            .collect(),
        "concept" => genre_or(value, None).into_iter().collect(),
        _ => {
            let facet = facets_for(key)
                .iter()
                .copied()
                .find(|f| active(f))
                .map(str::to_owned)
                .or_else(|| active(key).then(|| key.to_owned()));
            let Some(facet) = facet else {
                return Vec::new();
            };
            // Look-ups and PDF info may send a list in one value.
            let split = facet == "genre"
                || (source != "comicinfo"
                    && source != "opf"
                    && !WHOLE_FACETS.contains(&facet.as_str()));
            if split && value.contains([',', ';']) && facet != "level_range" {
                crate::extract::split_list(value)
                    .into_iter()
                    .map(|v| (facet.clone(), v))
                    .collect()
            } else {
                vec![(facet, value.to_owned())]
            }
        }
    }
}

/// The strongest source naming a tag: (rank, source).
type Wanted = (u8, String);

/// Item ids as a JSON array for `json_each`.
fn json_ids(ids: &[i64]) -> String {
    serde_json::to_string(ids).expect("ids serialize")
}

/// Bring the tags of `items` (all items with `None`) in line with their signals (see
/// the module docs): add what the files and look-ups say, drop tags no source gives
/// any more, never touch the user's own tags or tombstones. Refreshes the search rows
/// of items whose tags changed.
pub(crate) fn sync(
    conn: &Connection,
    seed: &BTreeMap<String, Vec<SeedNode>>,
    items: Option<&[i64]>,
) -> Result<TagSyncReport> {
    let facets = active_facet_ids(conn)?;
    let mut report = TagSyncReport::default();
    if facets.is_empty() {
        return Ok(report);
    }
    let seeds = SeedIndex::new(seed);
    let genres = known_genres(conn, &seeds)?;
    // The closed type list: spellings of the library's types only.
    let types: HashSet<String> = seeds
        .by_facet
        .get(TYPE)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let scope = items.map(json_ids);
    let scoped = |sql: &str, column: &str| match &scope {
        Some(_) => format!("{sql} AND {column} IN (SELECT value FROM json_each(?1))"),
        None => sql.to_owned(),
    };

    // What the signals say: item → node → (rank, source).
    let mut wanted: HashMap<i64, HashMap<i64, Wanted>> = HashMap::new();
    let mut resolver = Resolver {
        seeds: &seeds,
        cache: HashMap::new(),
        created: 0,
        user: false,
        confirmed: HashSet::new(),
    };
    {
        let sql = scoped(
            "SELECT b.item_id, s.source, s.key, s.value, s.confidence
             FROM signals s JOIN blobs b ON b.hash = s.hash
             WHERE b.item_id IS NOT NULL AND s.source NOT IN ('user', 'path')",
            "b.item_id",
        );
        let mut stmt = conn.prepare(&sql)?;
        let map = |r: &rusqlite::Row<'_>| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, f64>(4)?,
            ))
        };
        let rows: Vec<(i64, String, String, String, f64)> = match &scope {
            Some(ids) => stmt
                .query_map([ids], map)?
                .collect::<rusqlite::Result<_>>()?,
            None => stmt.query_map([], map)?.collect::<rusqlite::Result<_>>()?,
        };
        for (item, source, key, value, confidence) in rows {
            let provider = source.starts_with(crate::analyze::PROVIDER_PREFIX);
            if provider && confidence < MIN_PROVIDER_CONFIDENCE {
                continue;
            }
            for (facet, value) in candidates(&source, &key, &value, &facets, &genres) {
                if facet == TYPE && !types.contains(&normalize_name(&value)) {
                    continue;
                }
                let Some(node) = resolver.node(conn, &facet, &value, provider)? else {
                    continue;
                };
                let rank = source_rank(&source);
                let slot = wanted.entry(item).or_default().entry(node);
                match slot {
                    std::collections::hash_map::Entry::Occupied(mut e) => {
                        if rank < e.get().0 || (rank == e.get().0 && source < e.get().1) {
                            e.insert((rank, source.clone()));
                        }
                    }
                    std::collections::hash_map::Entry::Vacant(e) => {
                        e.insert((rank, source.clone()));
                    }
                }
            }
        }
    }

    // Folder rules (`crate::bulk`): everything under the folder has the rule's tag,
    // above what any file or look-up says.
    {
        let rules: Vec<(i64, String, String, String)> = conn
            .prepare_cached(
                "SELECT r.node_id, n.type_id, n.name, r.folder FROM tag_rules r
                 JOIN nodes n ON n.id = r.node_id ORDER BY r.id",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let in_scope: Option<HashSet<i64>> = items.map(|ids| ids.iter().copied().collect());
        for (node, facet, name, folder) in rules {
            if !facets.contains(&facet)
                || (facet == TYPE && !types.contains(&normalize_name(&name)))
            {
                continue;
            }
            for item in crate::bulk::items_under(conn, &folder)? {
                if in_scope.as_ref().is_some_and(|s| !s.contains(&item)) {
                    continue;
                }
                wanted
                    .entry(item)
                    .or_default()
                    .insert(node, (0, crate::bulk::SOURCE_FOLDER.to_owned()));
            }
        }
    }

    // What is there: rows of active facets.
    let mut existing: HashMap<(i64, i64), (String, String)> = HashMap::new();
    {
        let sql = scoped(
            "SELECT t.item_id, t.node_id, t.source, t.state FROM item_tags t
             JOIN nodes n ON n.id = t.node_id
             JOIN node_types ty ON ty.id = n.type_id AND ty.facet = 1 AND ty.hierarchical = 0
             WHERE 1",
            "t.item_id",
        );
        let mut stmt = conn.prepare(&sql)?;
        let map = |r: &rusqlite::Row<'_>| {
            Ok((
                (r.get::<_, i64>(0)?, r.get::<_, i64>(1)?),
                (r.get::<_, String>(2)?, r.get::<_, String>(3)?),
            ))
        };
        let rows: Vec<((i64, i64), (String, String))> = match &scope {
            Some(ids) => stmt
                .query_map([ids], map)?
                .collect::<rusqlite::Result<_>>()?,
            None => stmt.query_map([], map)?.collect::<rusqlite::Result<_>>()?,
        };
        existing.extend(rows);
    }

    // One type per item: the user's own, else the strongest source's.
    let type_nodes: HashSet<i64> = conn
        .prepare_cached("SELECT id FROM nodes WHERE type_id = ?1")?
        .query_map([TYPE], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if !type_nodes.is_empty() {
        let user_typed: HashSet<i64> = existing
            .iter()
            .filter(|((_, node), (source, state))| {
                type_nodes.contains(node) && state == APPLIED && source == SOURCE_USER
            })
            .map(|((item, _), _)| *item)
            .collect();
        for (item, nodes) in &mut wanted {
            let best = nodes
                .iter()
                .filter(|(node, _)| type_nodes.contains(node))
                .min_by(|a, b| (a.1 .0, &a.1 .1, a.0).cmp(&(b.1 .0, &b.1 .1, b.0)))
                .map(|(node, _)| *node);
            let keep_type = (!user_typed.contains(item)).then_some(best).flatten();
            nodes.retain(|node, _| !type_nodes.contains(node) || Some(*node) == keep_type);
        }
    }

    let now = unix_now();
    let mut changed: HashSet<i64> = HashSet::new();
    let mut insert = conn.prepare_cached(
        "INSERT INTO item_tags(item_id, node_id, source, state, added)
         VALUES (?1, ?2, ?3, 'applied', ?4)",
    )?;
    let mut update = conn
        .prepare_cached("UPDATE item_tags SET source = ?3 WHERE item_id = ?1 AND node_id = ?2")?;
    let mut delete =
        conn.prepare_cached("DELETE FROM item_tags WHERE item_id = ?1 AND node_id = ?2")?;
    // Deterministic order (ids grow with insertion), so `added` ties break the same way.
    let mut wanted_sorted: Vec<(i64, Vec<(i64, Wanted)>)> = wanted
        .into_iter()
        .map(|(item, nodes)| {
            let mut nodes: Vec<(i64, Wanted)> = nodes.into_iter().collect();
            nodes.sort_by_key(|(node, _)| *node);
            (item, nodes)
        })
        .collect();
    wanted_sorted.sort_by_key(|(item, _)| *item);
    let mut keep: HashSet<(i64, i64)> = HashSet::new();
    for (item, nodes) in &wanted_sorted {
        for (node, (_, source)) in nodes {
            keep.insert((*item, *node));
            match existing.get(&(*item, *node)) {
                None => {
                    insert.execute(params![item, node, source, now])?;
                    report.added += 1;
                    changed.insert(*item);
                }
                Some((old, state)) if state == APPLIED && old != SOURCE_USER && old != source => {
                    update.execute(params![item, node, source])?;
                }
                Some(_) => {}
            }
        }
    }
    for ((item, node), (source, state)) in &existing {
        if state == APPLIED && source != SOURCE_USER && !keep.contains(&(*item, *node)) {
            delete.execute(params![item, node])?;
            report.removed += 1;
            changed.insert(*item);
        }
    }
    drop((insert, update, delete));
    report.items = changed.len();
    if resolver.created > 0 {
        ontology::bump_rev(conn)?;
    }
    if !changed.is_empty() {
        let mut ids: Vec<i64> = changed.into_iter().collect();
        ids.sort_unstable();
        refresh_fts(conn, ids)?;
    }
    Ok(report)
}

// ---- Reading -------------------------------------------------------------------------

/// The applied tags of an item in active facets, by facet order, then as added.
pub(crate) fn item_tags(conn: &Connection, item: i64) -> Result<Vec<ItemTag>> {
    let mut stmt = conn.prepare_cached(
        "SELECT n.id, n.type_id, n.name, t.source FROM item_tags t
         JOIN nodes n ON n.id = t.node_id
         JOIN node_types ty ON ty.id = n.type_id AND ty.facet = 1 AND ty.hierarchical = 0
         WHERE t.item_id = ?1 AND t.state = 'applied'
         ORDER BY ty.position, n.type_id, t.added, t.rowid",
    )?;
    let rows = stmt
        .query_map([item], |r| {
            Ok(ItemTag {
                id: r.get(0)?,
                facet: r.get(1)?,
                name: r.get(2)?,
                source: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Each item's primary tag per facet in `facets`, keyed by `(item id, facet)`: of the
/// applied tags of that facet, the one from the strongest source (the user, then the
/// file's own metadata, then the file name, then look-ups), then the earliest added.
/// Tag levels use it as the item's folder.
pub fn primary_tags(
    conn: &Connection,
    facets: &[String],
) -> Result<HashMap<(i64, String), String>> {
    let mut out: HashMap<(i64, String), (u8, i64, i64, String)> = HashMap::new();
    if facets.is_empty() {
        return Ok(HashMap::new());
    }
    let types = serde_json::to_string(facets).expect("facets serialize");
    let mut stmt = conn.prepare_cached(
        "SELECT t.item_id, n.type_id, n.name, t.source, t.added, t.rowid FROM item_tags t
         JOIN nodes n ON n.id = t.node_id
         WHERE t.state = 'applied' AND n.type_id IN (SELECT value FROM json_each(?1))",
    )?;
    let rows = stmt.query_map([types], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, i64>(5)?,
        ))
    })?;
    for row in rows {
        let (item, facet, name, source, added, rowid) = row?;
        let key = (source_rank(&source), added, rowid, name);
        match out.entry((item, facet)) {
            std::collections::hash_map::Entry::Occupied(mut e) => {
                if (key.0, key.1, key.2) < (e.get().0, e.get().1, e.get().2) {
                    e.insert(key);
                }
            }
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(key);
            }
        }
    }
    Ok(out.into_iter().map(|(k, v)| (k, v.3)).collect())
}

impl Catalog {
    /// All tag groups with their use, in display order, then [`DECADE`] (derived).
    /// `tag_levels`: the schema's tag levels (marks `folder_level`).
    pub fn facets(&self, tag_levels: &[String]) -> Result<Vec<FacetInfo>> {
        let conn = self.conn();
        let mut counts: HashMap<String, (u64, u64)> = HashMap::new();
        let mut stmt = conn.prepare_cached(
            "SELECT n.type_id, count(DISTINCT t.node_id), count(DISTINCT t.item_id)
             FROM item_tags t JOIN nodes n ON n.id = t.node_id
             WHERE t.state = 'applied' GROUP BY n.type_id",
        )?;
        for row in stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })? {
            let (facet, values, items) = row?;
            counts.insert(
                facet,
                (
                    u64::try_from(values).unwrap_or(0),
                    u64::try_from(items).unwrap_or(0),
                ),
            );
        }
        let mut out: Vec<FacetInfo> = active_facets(conn)?
            .into_iter()
            .map(|(id, label)| {
                let (values, items) = counts.get(&id).copied().unwrap_or((0, 0));
                FacetInfo {
                    folder_level: tag_levels.contains(&id),
                    id,
                    label,
                    values,
                    items,
                    derived: false,
                }
            })
            .collect();
        let (values, items) = self.decade_use()?;
        out.push(FacetInfo {
            id: DECADE.into(),
            label: DECADE_LABEL.into(),
            values,
            items,
            folder_level: tag_levels.iter().any(|t| t == DECADE),
            derived: true,
        });
        Ok(out)
    }

    /// (distinct decades, items with a release year).
    fn decade_use(&self) -> Result<(u64, u64)> {
        let (decades, items): (i64, i64) = self.conn().query_row(
            &format!(
                "{} SELECT count(DISTINCT (r.year / 10) * 10), count(r.year) FROM rows r
                 WHERE r.year BETWEEN 1800 AND 2199",
                crate::catalog::query::ROWS_CTE
            ),
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((
            u64::try_from(decades).unwrap_or(0),
            u64::try_from(items).unwrap_or(0),
        ))
    }

    /// The applied tags of item `uid`.
    pub fn item_tags(&self, uid: &str) -> Result<Vec<ItemTag>> {
        let item = item_id(self.conn(), uid)?;
        item_tags(self.conn(), item)
    }

    /// Values of facet `facet` whose name or alias has a word starting with `search`
    /// (all values without one), most used first; `limit` at most.
    pub fn tag_values(
        &self,
        facet: &str,
        search: Option<&str>,
        limit: usize,
    ) -> Result<Vec<TagValue>> {
        let conn = self.conn();
        let limit = i64::try_from(limit.clamp(1, 10_000)).unwrap_or(10_000);
        let search = search.map(normalize_name).filter(|s| !s.is_empty());
        let (head, word) = match &search {
            Some(s) => {
                let s = s
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_");
                (format!("{s}%"), format!("% {s}%"))
            }
            None => (String::new(), String::new()),
        };
        let mut stmt = conn.prepare_cached(
            "SELECT n.id, n.name, count(t.item_id) AS c FROM nodes n
             LEFT JOIN item_tags t ON t.node_id = n.id AND t.state = 'applied'
             WHERE n.type_id = ?1
               AND (?2 = '' OR n.id IN (SELECT node_id FROM node_aliases
                    WHERE alias LIKE ?2 ESCAPE '\\' OR alias LIKE ?3 ESCAPE '\\'))
             GROUP BY n.id ORDER BY c DESC, n.sort_name, n.id LIMIT ?4",
        )?;
        let rows = stmt
            .query_map(params![facet, head, word, limit], |r| {
                Ok(TagValue {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    count: u64::try_from(r.get::<_, i64>(2)?).unwrap_or(0),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Applied tags per source (`comicinfo`, `provider:comicvine`, `user`, …).
    pub fn tag_source_counts(&self) -> Result<BTreeMap<String, u64>> {
        let mut stmt = self.conn().prepare_cached(
            "SELECT t.source, count(*) FROM item_tags t JOIN nodes n ON n.id = t.node_id
             JOIN node_types ty ON ty.id = n.type_id AND ty.facet = 1 AND ty.hierarchical = 0
             WHERE t.state = 'applied' GROUP BY t.source",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    // ---- Editing -----------------------------------------------------------------

    /// Add a tag to item `uid` as the user: an existing value of `facet` (by name or
    /// alias, then the seed's spellings), else a new one. A tag the user removed
    /// earlier is applied again.
    pub fn item_tag_add(
        &mut self,
        uid: &str,
        facet: &str,
        name: &str,
        seed: &BTreeMap<String, Vec<SeedNode>>,
    ) -> Result<ItemTag> {
        let tx = self.conn_mut().transaction()?;
        let item = item_id(&tx, uid)?;
        let (node, _) = add_user_tag(&tx, &[item], facet, name, seed)?;
        let tag = tag_of(&tx, node, SOURCE_USER)?;
        tx.commit()?;
        Ok(tag)
    }

    /// Remove tag `node` from item `uid` as the user: it stays removed (a tombstone),
    /// whatever the file or a look-up says later.
    pub fn item_tag_remove(&mut self, uid: &str, node: i64) -> Result<()> {
        let tx = self.conn_mut().transaction()?;
        let item = item_id(&tx, uid)?;
        remove_user_tag(&tx, &[item], node)?;
        tx.commit()?;
        Ok(())
    }

    /// Remove every applied tag that came from `source` (`provider:comicvine`), as the
    /// user: they stay removed. Places (folder-level values) are not tags and stay.
    /// Returns the number of tags removed.
    pub fn tags_remove_source(&mut self, source: &str) -> Result<usize> {
        let tx = self.conn_mut().transaction()?;
        let items: Vec<i64> = tx
            .prepare(
                "SELECT DISTINCT item_id FROM item_tags WHERE source = ?1 AND state = 'applied'
                   AND node_id NOT IN (SELECT n.id FROM nodes n JOIN node_types ty
                                       ON ty.id = n.type_id WHERE ty.hierarchical)",
            )?
            .query_map([source], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let removed = tx.execute(
            "UPDATE item_tags SET state = 'removed' WHERE source = ?1 AND state = 'applied'
               AND node_id NOT IN (SELECT n.id FROM nodes n JOIN node_types ty
                                   ON ty.id = n.type_id WHERE ty.hierarchical)",
            [source],
        )?;
        refresh_fts(&tx, items)?;
        ontology::bump_rev(&tx)?;
        tx.commit()?;
        Ok(removed)
    }

    /// Add a tag group named `label`; its id is made from the label (`Story arc` →
    /// `story_arc`, made unique).
    pub fn facet_add(&mut self, label: &str) -> Result<FacetInfo> {
        let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
        if label.is_empty() || label.chars().count() > 60 {
            return Err(Error::InvalidOntology(
                "a tag group needs a name of at most 60 characters".into(),
            ));
        }
        let tx = self.conn_mut().transaction()?;
        let wanted = normalize_name(&label);
        let taken = active_facets(&tx)?
            .iter()
            .any(|(_, existing)| normalize_name(existing) == wanted)
            || wanted == normalize_name(DECADE_LABEL)
            || wanted == normalize_name(crate::format::FILE_TYPE_LABEL);
        if taken {
            return Err(Error::Conflict(format!(
                "there is a tag group called '{label}' already"
            )));
        }
        let base = facet_slug(&label);
        let mut id = base.clone();
        let mut n = 2;
        while tx
            .prepare_cached("SELECT 1 FROM node_types WHERE id = ?1")?
            .exists([&id])?
            || id == DECADE
            || id == crate::format::FILE_TYPE
        {
            id = format!("{base}_{n}");
            n += 1;
        }
        let position: i64 = tx.query_row(
            "SELECT COALESCE(max(position), -1) + 1 FROM node_types WHERE facet = 1",
            [],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO node_types(id, label, parent_type, hierarchical, facet, position)
             VALUES (?1, ?2, NULL, 0, 1, ?3)",
            params![id, label, position],
        )?;
        ontology::bump_rev(&tx)?;
        tx.commit()?;
        Ok(FacetInfo {
            id,
            label,
            values: 0,
            items: 0,
            folder_level: false,
            derived: false,
        })
    }

    /// Rename tag group `id`.
    pub fn facet_rename(&mut self, id: &str, label: &str) -> Result<()> {
        let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
        if label.is_empty() || label.chars().count() > 60 {
            return Err(Error::InvalidOntology(
                "a tag group needs a name of at most 60 characters".into(),
            ));
        }
        let tx = self.conn_mut().transaction()?;
        require_active(&tx, id)?;
        tx.execute(
            "UPDATE node_types SET label = ?2 WHERE id = ?1",
            params![id, label],
        )?;
        ontology::bump_rev(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Remove tag group `id` with all its tags (tombstones included). Refused for a
    /// group in `tag_levels` (remove it from the folder levels first). Returns the
    /// number of items that lost tags.
    pub fn facet_remove(&mut self, id: &str, tag_levels: &[String]) -> Result<usize> {
        if tag_levels.iter().any(|t| t == id) {
            return Err(Error::Conflict(
                "this tag group is a folder level; remove it from the folder structure first"
                    .into(),
            ));
        }
        let tx = self.conn_mut().transaction()?;
        require_active(&tx, id)?;
        let items: Vec<i64> = tx
            .prepare(
                "SELECT DISTINCT t.item_id FROM item_tags t JOIN nodes n ON n.id = t.node_id
                 WHERE n.type_id = ?1",
            )?
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let affected: usize = tx.query_row(
            "SELECT count(DISTINCT t.item_id) FROM item_tags t JOIN nodes n ON n.id = t.node_id
             WHERE n.type_id = ?1 AND t.state = 'applied'",
            [id],
            |r| r.get::<_, i64>(0).map(|n| usize::try_from(n).unwrap_or(0)),
        )?;
        tx.execute(
            "DELETE FROM item_tags WHERE node_id IN (SELECT id FROM nodes WHERE type_id = ?1)",
            [id],
        )?;
        // Values a suggestion still names stay.
        tx.execute(
            "DELETE FROM nodes WHERE type_id = ?1
               AND id NOT IN (SELECT node_id FROM suggestion_nodes)",
            [id],
        )?;
        let still_used: bool = tx
            .prepare_cached(
                "SELECT 1 FROM nodes WHERE type_id = ?1
                 UNION ALL SELECT 1 FROM node_types WHERE parent_type = ?1",
            )?
            .exists([id])?;
        if still_used {
            tx.execute("UPDATE node_types SET facet = 0 WHERE id = ?1", [id])?;
        } else {
            tx.execute("DELETE FROM node_rejections WHERE type_id = ?1", [id])?;
            tx.execute("DELETE FROM node_types WHERE id = ?1", [id])?;
        }
        refresh_fts(&tx, items)?;
        ontology::bump_rev(&tx)?;
        tx.commit()?;
        Ok(affected)
    }

    /// Bring every item's tags in line with its signals (see [`sync`]).
    pub fn tags_sync(&mut self, seed: &BTreeMap<String, Vec<SeedNode>>) -> Result<TagSyncReport> {
        let tx = self.conn_mut().transaction()?;
        let report = sync(&tx, seed, None)?;
        tx.commit()?;
        Ok(report)
    }
}

/// `Story arc` → `story_arc`; ASCII letters and digits, `tags` when nothing is left.
fn facet_slug(label: &str) -> String {
    let norm = normalize_name(label);
    let mut out = String::new();
    for c in norm.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    let out = out.trim_end_matches('_').to_owned();
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        format!("tags_{out}").trim_end_matches('_').to_owned()
    } else {
        out
    }
}

/// Tag `items` with value `name` of `facet` as the user (see
/// [`Catalog::item_tag_add`]): returns the tag's node and how many items it was new on.
/// For [`TYPE`] it replaces each item's other type.
pub(crate) fn add_user_tag(
    tx: &Connection,
    items: &[i64],
    facet: &str,
    name: &str,
    seed: &BTreeMap<String, Vec<SeedNode>>,
) -> Result<(i64, usize)> {
    let node = user_node(tx, facet, name, seed)?;
    let now = unix_now();
    let mut had = tx.prepare_cached(
        "SELECT 1 FROM item_tags WHERE item_id = ?1 AND node_id = ?2 AND state = 'applied'",
    )?;
    let mut replace_type = tx.prepare_cached(
        "DELETE FROM item_tags WHERE item_id = ?1 AND node_id != ?2 AND state = 'applied'
           AND node_id IN (SELECT id FROM nodes WHERE type_id = ?3)",
    )?;
    let mut insert = tx.prepare_cached(
        "INSERT INTO item_tags(item_id, node_id, source, state, added)
         VALUES (?1, ?2, 'user', 'applied', ?3)
         ON CONFLICT(item_id, node_id) DO UPDATE SET source = 'user', state = 'applied'",
    )?;
    let mut added = 0;
    for &item in items {
        if !had.exists(params![item, node])? {
            added += 1;
        }
        if facet == TYPE {
            // One type per item: the chosen one replaces any other.
            replace_type.execute(params![item, node, TYPE])?;
        }
        insert.execute(params![item, node, now])?;
    }
    drop((had, replace_type, insert));
    refresh_fts(tx, items.iter().copied())?;
    ontology::bump_rev(tx)?;
    Ok((node, added))
}

/// The node of value `name` of `facet` as the user names it: an existing value (by
/// name or alias, then the seed's spellings), else a new confirmed one; a rejection
/// of it is lifted. Types must be one of the library's.
pub(crate) fn user_node(
    tx: &Connection,
    facet: &str,
    name: &str,
    seed: &BTreeMap<String, Vec<SeedNode>>,
) -> Result<i64> {
    require_active(tx, facet)?;
    let seeds = SeedIndex::new(seed);
    // Types are a closed list (`[types]`): only the library's own.
    if facet == TYPE
        && !seeds
            .by_facet
            .get(TYPE)
            .is_some_and(|m| m.contains_key(&normalize_name(name)))
    {
        return Err(Error::Conflict(format!(
            "'{}' is not one of this library's types",
            name.trim()
        )));
    }
    let mut resolver = Resolver {
        seeds: &seeds,
        cache: HashMap::new(),
        created: 0,
        user: true,
        confirmed: HashSet::new(),
    };
    resolver
        .node(tx, facet, name, false)?
        .ok_or_else(|| Error::InvalidOntology("tag names cannot be empty".into()))
}

/// Remove tag `node` from `items` as the user: tombstones, so it stays removed
/// whatever the files or a look-up say later. Returns how many items had it.
pub(crate) fn remove_user_tag(tx: &Connection, items: &[i64], node: i64) -> Result<usize> {
    if !tx
        .prepare_cached("SELECT 1 FROM nodes WHERE id = ?1")?
        .exists([node])?
    {
        return Err(Error::NodeNotFound(node));
    }
    let mut had = tx.prepare_cached(
        "SELECT 1 FROM item_tags WHERE item_id = ?1 AND node_id = ?2 AND state = 'applied'",
    )?;
    let mut tomb = tx.prepare_cached(
        "INSERT INTO item_tags(item_id, node_id, source, state, added)
         VALUES (?1, ?2, 'user', 'removed', ?3)
         ON CONFLICT(item_id, node_id) DO UPDATE SET state = 'removed'",
    )?;
    let now = unix_now();
    let mut removed = 0;
    for &item in items {
        if had.exists(params![item, node])? {
            removed += 1;
        }
        tomb.execute(params![item, node, now])?;
    }
    drop((had, tomb));
    refresh_fts(tx, items.iter().copied())?;
    ontology::bump_rev(tx)?;
    Ok(removed)
}

/// Tag `node` as shown on an item, with `source`.
pub(crate) fn tag_of(conn: &Connection, node: i64, source: &str) -> Result<ItemTag> {
    Ok(conn.query_row(
        "SELECT id, type_id, name FROM nodes WHERE id = ?1",
        [node],
        |r| {
            Ok(ItemTag {
                id: r.get(0)?,
                facet: r.get(1)?,
                name: r.get(2)?,
                source: source.into(),
            })
        },
    )?)
}

pub(crate) fn item_id(conn: &Connection, uid: &str) -> Result<i64> {
    conn.prepare_cached(
        "SELECT id FROM items WHERE uid = ?1
         UNION ALL
         SELECT i.id FROM item_redirects r JOIN items i ON i.uid = r.new_uid
         WHERE r.old_uid = ?1
         LIMIT 1",
    )?
    .query_row([uid], |r| r.get(0))
    .optional()?
    .ok_or_else(|| Error::ItemNotFound(uid.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_pdf_author_is_no_credit() {
        let ttrpg = set(&["genre", "designer", "topics"]);
        let comics = set(&["genre", "writer"]);
        let none = HashSet::new();
        assert!(candidates("pdfinfo", "author", "Srm", &ttrpg, &none).is_empty());
        assert!(candidates("pdfinfo", "author", "Grant Morrison", &comics, &none).is_empty());
        // EPUB and ComicInfo creators still are.
        assert_eq!(
            candidates("opf", "author", "Keith Baker", &ttrpg, &none),
            [("designer".to_owned(), "Keith Baker".to_owned())]
        );
        assert_eq!(
            candidates("comicinfo", "writer", "Grant Morrison", &comics, &none),
            [("writer".to_owned(), "Grant Morrison".to_owned())]
        );
    }

    #[test]
    fn creator_names_are_cleaned() {
        let c = |raw: &str| clean_value("designer", raw);
        assert_eq!(c("Emanoel Melo et al.").as_deref(), Some("Emanoel Melo"));
        assert_eq!(
            c("Catalyst Game Labs | www.catalystgamelabs.com").as_deref(),
            Some("Catalyst Game Labs")
        );
        for junk in [
            "Owner",
            "Tournament Coordinator",
            "Copyright 2024 Paizo Inc.",
            "© Chaosium",
            "Tobiashartranft@gmail.com",
            "www.example.com",
            "Administrator",
        ] {
            assert_eq!(c(junk), None, "{junk}");
        }
        assert_eq!(c("Sandy Petersen").as_deref(), Some("Sandy Petersen"));
        // Only creators: a genre called "Owner" would stay (cleaned like any value).
        assert_eq!(clean_value("genre", "Owner").as_deref(), Some("Owner"));
    }

    #[test]
    fn epub_subjects_are_genres_only_when_known() {
        let genres = set(&["horror"]);
        let ttrpg = set(&["genre", "topics"]);
        let books = set(&["genre", "subjects"]);
        let neither = set(&["genre"]);
        assert_eq!(
            candidates("opf", "subject", "Horror", &ttrpg, &genres),
            [("genre".to_owned(), "Horror".to_owned())]
        );
        assert_eq!(
            candidates("opf", "subject", "GUMSHOE", &ttrpg, &genres),
            [("topics".to_owned(), "GUMSHOE".to_owned())]
        );
        assert_eq!(
            candidates("opf", "subject", "GUMSHOE", &books, &genres),
            [("subjects".to_owned(), "GUMSHOE".to_owned())]
        );
        assert!(candidates("opf", "subject", "GUMSHOE", &neither, &genres).is_empty());
    }

    #[test]
    fn signals_map_to_facets() {
        let comics = set(&[
            "genre",
            "writer",
            "artist",
            "characters",
            "story_arc",
            "format",
            "language",
        ]);
        let genres: HashSet<String> = ["horror", "science fiction", "sci fi"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let c =
            |source: &str, key: &str, value: &str| candidates(source, key, value, &comics, &genres);
        let pair = |f: &str, v: &str| (f.to_owned(), v.to_owned());
        assert_eq!(c("comicinfo", "genre", "Horror"), [pair("genre", "Horror")]);
        assert_eq!(c("comicinfo", "writer", "A, B"), [pair("writer", "A, B")]);
        assert_eq!(
            c("provider:metron", "genre", "Horror, Crime"),
            [pair("genre", "Horror"), pair("genre", "Crime")]
        );
        assert_eq!(c("opf", "co_author", "X"), [pair("writer", "X")]);
        assert_eq!(c("opf", "illustrator", "Y"), [pair("artist", "Y")]);
        assert_eq!(
            c("comicinfo", "team", "X-Men"),
            [pair("characters", "X-Men")]
        );
        // Keywords: only known genres (no subjects group in comics).
        assert_eq!(
            c("pdfinfo", "keywords", "D&D; horror, adventure"),
            [pair("genre", "horror")]
        );
        // Subjects: known genres, else genre (no subjects group).
        assert_eq!(
            c("opf", "subject", "FICTION / Science Fiction / General"),
            [pair("genre", "Science Fiction")]
        );
        assert_eq!(c("provider:comicvine", "concept", "Time Travel"), []);
        assert_eq!(
            c("provider:comicvine", "concept", "Sci-Fi"),
            [pair("genre", "Sci-Fi")]
        );
        assert_eq!(c("comicinfo", "series", "Saga"), []);
        assert_eq!(c("comicinfo", "publisher", "DC"), []);

        let books = set(&["genre", "language", "subjects"]);
        let b = |key: &str, value: &str| candidates("opf", key, value, &books, &genres);
        assert_eq!(b("subject", "Horror"), [pair("genre", "Horror")]);
        assert_eq!(b("subject", "Dragons"), [pair("subjects", "Dragons")]);
        // The author is a folder level in books: no tag.
        assert_eq!(b("author", "Tolkien"), []);
        assert_eq!(
            candidates("pdfinfo", "keywords", "Dragons", &books, &genres),
            [pair("subjects", "Dragons")]
        );
        // A custom group takes values of its own key (look-ups, scripts).
        let custom = set(&["mood"]);
        assert_eq!(
            candidates("provider:llm", "mood", "Bleak", &custom, &genres),
            [pair("mood", "Bleak")]
        );
    }

    #[test]
    fn values_are_cleaned() {
        assert_eq!(clean_value("genre", "  horror ").as_deref(), Some("Horror"));
        assert_eq!(
            clean_value("genre", "science   fiction").as_deref(),
            Some("Science Fiction")
        );
        assert_eq!(clean_value("genre", "X-Men").as_deref(), Some("X-Men"));
        assert_eq!(clean_value("genre", "Unknown"), None);
        assert_eq!(clean_value("age_rating", "Rating Pending"), None);
        assert_eq!(clean_value("language", "en-GB").as_deref(), Some("English"));
        assert_eq!(clean_value("language", "fr").as_deref(), Some("French"));
        assert_eq!(clean_value("language", "xx").as_deref(), Some("XX"));
        assert_eq!(language_name("Deutsch"), "Deutsch");
    }

    #[test]
    fn slugs_and_decades() {
        assert_eq!(facet_slug("Story arc"), "story_arc");
        assert_eq!(facet_slug("Ünïverse!"), "universe");
        assert_eq!(facet_slug("2000 AD"), "tags_2000_ad");
        assert_eq!(facet_slug("***"), "tags");
        assert_eq!(decade_name(1990), "1990s");
        assert!(source_rank("user") < source_rank("comicinfo"));
        assert!(source_rank("filename") < source_rank("provider:comicvine"));
    }
}
