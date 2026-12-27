//! What a library of videos shows about its files (design §6.7), whether organizing is
//! on or off: the shows with their episodes in order and how many were watched, and the
//! facts of an item ([`facts`]) for lists.
//!
//! A placed episode belongs to the show of its place; others to the suggested one, else
//! to the one their path names. So a library that is only a catalog has shows too.

use super::{query::ItemDetail, reading, Catalog};
use crate::{
    extract::SOURCE_NFO,
    hash::ContentHash,
    ontology::normalize::normalize_name,
    video::{self, Number, Shelf},
    Result,
};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
};

/// A show of the library with its counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowInfo {
    /// Names the show in [`super::ItemFilter::show`]; `""` for videos of no show.
    pub key: String,
    pub name: String,
    pub episodes: u64,
    pub watched: u64,
    /// Episodes begun but not finished.
    pub watching: u64,
    /// In order, specials and extras last.
    pub seasons: Vec<SeasonInfo>,
    /// The first episode, whose cover can stand for the show.
    pub cover_uid: String,
    #[serde(skip)]
    pub cover_id: i64,
    /// The next episode to watch, for a show that was begun and isn't finished.
    pub next: Option<EpisodeRef>,
    /// Folders its episodes are in (library-relative), for its poster.
    #[serde(skip)]
    pub folders: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeasonInfo {
    pub name: String,
    pub episodes: u64,
    pub watched: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EpisodeRef {
    pub uid: String,
    #[serde(skip)]
    pub id: i64,
    /// `S01E02`, if it has a number.
    pub code: Option<String>,
    pub title: Option<String>,
}

/// One video of a library of shows.
#[derive(Debug, Clone)]
struct Row {
    id: i64,
    uid: String,
    reading: String,
    folder: String,
    show: String,
    season: String,
    /// Sorts episodes within a show: regular seasons, then specials, then extras.
    order: (u8, u32, u32, String),
    code: Option<String>,
    title: Option<String>,
}

/// Same for every spelling of a show; its year tells two shows of one name apart.
fn show_key(name: &str) -> (String, Option<i64>) {
    let (title, year) = video::split_place(name);
    (normalize_name(&title), year)
}

fn key_text((name, year): &(String, Option<i64>)) -> String {
    match year {
        Some(year) => format!("{name} ({year})"),
        None => name.clone(),
    }
}

/// The parts of `S01E02`, `S01E02-E03` or `2024-05-06`.
fn read_code(code: &str) -> Option<Number> {
    video::episode(&format!("X - {code}.mkv")).map(|e| e.number)
}

fn order_of(number: Option<&Number>, path: &str) -> (u8, u32, u32, String) {
    let tail = super::natural_sort_key(path);
    match number {
        Some(Number::Episode {
            season: 0, first, ..
        }) => (1, 0, *first, tail),
        Some(Number::Episode { season, first, .. }) => (0, *season, *first, tail),
        Some(Number::Date(date)) => {
            let part = |r: std::ops::Range<usize>| {
                date.get(r).and_then(|p| p.parse::<u32>().ok()).unwrap_or(0)
            };
            (0, part(0..4), part(5..7) * 100 + part(8..10), tail)
        }
        Some(Number::Extra) | None => (2, 0, 0, tail),
    }
}

fn season_of(number: Option<&Number>) -> String {
    match number {
        Some(Number::Episode { season, .. }) => video::season_name(*season),
        Some(Number::Date(date)) => format!("Season {}", date.get(..4).unwrap_or_default()),
        Some(Number::Extra) | None => video::EXTRAS.to_owned(),
    }
}

fn is_shows(conn: &Connection) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM node_types WHERE id = ?1 AND hierarchical = 1",
            [video::SHOW],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Every video of a library of shows, show by show, in order.
fn rows(conn: &Connection) -> Result<Vec<Row>> {
    if !is_shows(conn)? {
        return Ok(Vec::new());
    }
    let level = |table: &str, extra: &str, kind: &str| {
        format!(
            "(SELECT n.name FROM {table} t JOIN nodes n ON n.id = t.node_id
              WHERE t.item_id = i.id AND n.type_id = '{kind}' {extra} LIMIT 1)"
        )
    };
    let place = |kind: &str| {
        format!(
            "COALESCE({}, {})",
            level("item_tags", "AND t.state = 'applied'", kind),
            level("suggestion_nodes", "", kind)
        )
    };
    let field = |key: &str| {
        format!(
            "COALESCE(CASE WHEN json_valid(i.fields) THEN json_extract(i.fields, '$.{key}') END,
                      CASE WHEN json_valid(g.fields) THEN json_extract(g.fields, '$.{key}') END)"
        )
    };
    let sql = format!(
        "SELECT i.id, i.uid, i.reading,
                COALESCE((SELECT l.path FROM blobs b JOIN locations l ON l.hash = b.hash
                          WHERE b.item_id = i.id AND l.state <> 'excluded'
                          ORDER BY b.role = 'main' DESC, b.preferred DESC,
                                   l.state = 'missing', l.path LIMIT 1),
                         (SELECT l.path FROM locations l
                          WHERE l.item_id = i.id AND l.hash IS NULL AND l.state <> 'excluded'
                          ORDER BY l.path LIMIT 1)),
                {}, {}, CAST({} AS TEXT), CAST({} AS TEXT),
                (SELECT s.value FROM signals s JOIN blobs b ON b.hash = s.hash
                 WHERE b.item_id = i.id
                   AND (s.source = '{SOURCE_NFO}' AND s.key = 'title'
                        OR s.source LIKE 'provider:%' AND s.key = 'episode_title')
                 ORDER BY s.source = '{SOURCE_NFO}' DESC, s.confidence DESC LIMIT 1)
         FROM items i LEFT JOIN suggestions g ON g.item_id = i.id",
        place(video::SHOW),
        place(video::SEASON),
        field("code"),
        field("episode_title"),
    );
    let mut out = Vec::new();
    let mut stmt = conn.prepare_cached(&sql)?;
    let mut found = stmt.query([])?;
    while let Some(r) = found.next()? {
        // All files left out by the scan rules: not listed.
        let Some(path) = r.get::<_, Option<String>>(3)? else {
            continue;
        };
        if !video::is_video(&path) {
            continue;
        }
        let (place_show, place_season): (Option<String>, Option<String>) = (r.get(4)?, r.get(5)?);
        let (code, title, known): (Option<String>, Option<String>, Option<String>) =
            (r.get(6)?, r.get(7)?, r.get(8)?);
        let named = video::episode(&path);
        let number = code
            .as_deref()
            .and_then(read_code)
            .or_else(|| named.as_ref().map(|e| e.number.clone()));
        let text = |t: Option<String>| t.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
        out.push(Row {
            id: r.get(0)?,
            uid: r.get(1)?,
            reading: r.get(2)?,
            folder: path.rsplit_once('/').map_or("", |(d, _)| d).to_owned(),
            show: place_show
                .or_else(|| named.as_ref().and_then(|e| e.show().map(str::to_owned)))
                .unwrap_or_default(),
            season: place_season.unwrap_or_else(|| season_of(number.as_ref())),
            order: order_of(number.as_ref(), &path),
            code: number.as_ref().and_then(Number::code),
            title: text(title)
                .or_else(|| text(known).filter(|_| number != Some(Number::Extra)))
                .or_else(|| named.and_then(|e| e.title)),
        });
    }
    // A show named with its year in one place and without it in another is one show, as
    // long as only one year is known.
    let mut years: HashMap<String, BTreeSet<i64>> = HashMap::new();
    for row in &out {
        let (name, year) = show_key(&row.show);
        years.entry(name).or_default().extend(year);
    }
    for row in &mut out {
        let (name, year) = show_key(&row.show);
        let known = &years[&name];
        let year = year.or_else(|| (known.len() == 1).then(|| *known.first().expect("one")));
        if let (Some(year), (title, None)) = (year, video::split_place(&row.show)) {
            if !title.is_empty() {
                row.show = video::place_name(&title, Some(year));
            }
        }
    }
    out.sort_by_cached_key(|r| {
        (
            super::natural_sort_key(&key_text(&show_key(&r.show))),
            r.order.clone(),
            r.id,
        )
    });
    Ok(out)
}

/// Ids of the show's videos, in order.
pub(super) fn ids(conn: &Connection, key: &str) -> Result<Vec<i64>> {
    Ok(rows(conn)?
        .into_iter()
        .filter(|r| key_text(&show_key(&r.show)) == key)
        .map(|r| r.id)
        .collect())
}

impl Catalog {
    /// What the library holds, if it is a library of videos.
    pub fn shelf(&self) -> Result<Option<Shelf>> {
        let mut stmt = self
            .conn()
            .prepare_cached("SELECT id FROM node_types WHERE hierarchical = 1")?;
        let levels = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Shelf::of(levels.iter().map(String::as_str)))
    }

    /// The shows of a TV library by name, videos of no show last. Empty for other
    /// libraries.
    pub fn shows(&self) -> Result<Vec<ShowInfo>> {
        let mut out: Vec<ShowInfo> = Vec::new();
        for row in rows(self.conn())? {
            let key = key_text(&show_key(&row.show));
            if out.last().is_none_or(|s| s.key != key) {
                out.push(ShowInfo {
                    key,
                    name: row.show.clone(),
                    episodes: 0,
                    watched: 0,
                    watching: 0,
                    seasons: Vec::new(),
                    cover_uid: row.uid.clone(),
                    cover_id: row.id,
                    next: None,
                    folders: Vec::new(),
                });
            }
            let show = out.last_mut().expect("just added");
            let watched = row.reading == reading::READ;
            show.episodes += 1;
            show.watched += u64::from(watched);
            show.watching += u64::from(row.reading == reading::READING);
            if show.folders.last() != Some(&row.folder) && !show.folders.contains(&row.folder) {
                show.folders.push(row.folder);
            }
            // Extras are never what comes next.
            if !watched && show.next.is_none() && row.order.0 == 0 {
                show.next = Some(EpisodeRef {
                    uid: row.uid,
                    id: row.id,
                    code: row.code,
                    title: row.title,
                });
            }
            match show.seasons.iter_mut().find(|s| s.name == row.season) {
                Some(season) => {
                    season.episodes += 1;
                    season.watched += u64::from(watched);
                }
                None => show.seasons.push(SeasonInfo {
                    name: row.season,
                    episodes: 1,
                    watched: u64::from(watched),
                }),
            }
        }
        for show in &mut out {
            if show.watched + show.watching == 0 || show.key.is_empty() {
                show.next = None;
            }
        }
        // Videos of no show sort first ("" before all names) and go last.
        if out.first().is_some_and(|s| s.key.is_empty()) {
            out.rotate_left(1);
        }
        Ok(out)
    }

    /// The videos of the show `key` in order, as uids; with `season`, only that one's.
    pub fn show_episodes(&self, key: &str, season: Option<&str>) -> Result<Vec<String>> {
        Ok(rows(self.conn())?
            .into_iter()
            .filter(|r| key_text(&show_key(&r.show)) == key)
            .filter(|r| season.is_none_or(|s| s == r.season))
            .map(|r| r.uid)
            .collect())
    }
}

/// The poster in a show's own folder (`poster.jpg`, `folder.jpg`), found through the
/// folders of its episodes, and the key its thumbnail is cached under (which changes with
/// the file). `resolve` gives the folder on disk.
pub fn poster(
    show: &ShowInfo,
    resolve: &dyn Fn(&str) -> PathBuf,
) -> Option<(ContentHash, PathBuf)> {
    show.folders.iter().find_map(|folder| {
        let folder = video::show_folder(folder)?;
        let path = video::show_poster(&resolve(&folder))?;
        let meta = path.metadata().ok()?;
        let changed = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let key = format!("show-poster\0{}\0{changed}\0{}", path.display(), meta.len());
        Some((ContentHash(*blake3::hash(key.as_bytes()).as_bytes()), path))
    })
}

/// What is known about an item, for lists: its own fields, over the suggested ones,
/// over what its files and their names say. In a library of shows also `show`, `season`,
/// `code` and `episode_title`.
pub fn facts(detail: &ItemDetail, shelf: Option<Shelf>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut set = |key: &str, value: Option<String>| {
        if let Some(value) = value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()) {
            out.insert(key.to_owned(), value);
        }
    };
    let path = main_path(detail);
    if let (Some(shelf), Some(path)) = (shelf, path.filter(|p| video::is_video(p))) {
        match shelf {
            Shelf::Movies => {
                if let Some(movie) = video::movie(path) {
                    set("year", movie.year.map(|y| y.to_string()));
                    set("cut", movie.cut);
                    set("quality", movie.quality.label());
                }
            }
            Shelf::Shows => {
                if let Some(episode) = video::episode(path) {
                    set("show", episode.show().map(str::to_owned));
                    set("season", Some(episode.season()));
                    set("code", episode.code());
                    if let Number::Date(date) = &episode.number {
                        set("aired", Some(date.clone()));
                    }
                    set("episode_title", episode.title.clone());
                    set("quality", episode.quality.label());
                }
            }
        }
    }
    // The surest signal of each fact; the user's and the files' own come before look-ups.
    let mut best: HashMap<&str, (u8, f64, &str)> = HashMap::new();
    for s in &detail.signals {
        let key = match (shelf, s.key.as_str()) {
            (Some(Shelf::Shows), "title") if s.source == SOURCE_NFO => "episode_title",
            (
                _,
                k @ ("year" | "aired" | "runtime" | "author" | "series" | "series_index"
                | "episode_title" | "volume" | "issue"),
            ) => k,
            _ => continue,
        };
        let rank = (
            crate::tags::source_rank(&s.source),
            s.confidence,
            s.value.as_str(),
        );
        let better = best
            .get(key)
            .is_none_or(|b| rank.0 < b.0 || rank.0 == b.0 && rank.1 > b.1);
        if better {
            best.insert(key, rank);
        }
    }
    for (key, (_, _, value)) in best {
        let value = match key {
            "year" => value.get(..4).unwrap_or_default(),
            _ => value,
        };
        set(key, Some(value.to_owned()));
    }
    let suggested = detail.suggestion.as_ref().map(|s| &s.fields);
    for fields in suggested.into_iter().chain([&detail.fields]) {
        for (key, value) in fields.as_object().into_iter().flatten() {
            set(
                key,
                match value {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                },
            );
        }
    }
    for node in &detail.item.path {
        set(&node.type_id, Some(node.name.clone()));
    }
    out
}

/// The item's main file: the one its row in a list stands for.
pub fn main_path(detail: &ItemDetail) -> Option<&str> {
    detail
        .blobs
        .iter()
        .filter(|b| !b.locations.is_empty())
        .min_by_key(|b| (!b.preferred, b.role != "main"))
        .and_then(|b| {
            b.locations
                .iter()
                .min_by_key(|l| l.state != "present")
                .map(|l| l.path.as_str())
        })
        .or_else(|| detail.placeholders.first().map(|l| l.path.as_str()))
}
