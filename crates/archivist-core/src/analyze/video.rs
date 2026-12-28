//! Movies and TV episodes in an analysis: which files belong to one, what it is called
//! and where it goes. The names themselves are read by [`crate::video`].

use super::{
    evidence::{Cand, CandValue, Evidence, ItemInput},
    group::{FileRef, Group},
    resolve::PROVIDER_PREFIX,
    vocab::Vocab,
};
use crate::{
    extract::{Signal, SOURCE_FILENAME, SOURCE_NFO, SOURCE_PATH, SOURCE_USER},
    ontology::normalize::normalize_name,
    video::{self, Shelf, MOVIE, SEASON, SHOW},
};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::atomic::{AtomicBool, Ordering},
};

/// Files with this key in one folder are versions (or parts) of one movie or episode:
/// title and year, or show, episode, and its title when the number is only guessed at.
type Key = (String, String, String);

/// What a video in a video library is, for grouping.
struct Main {
    index: usize,
    key: Key,
    /// Lines of the picture, for picking the version that stands for the item.
    lines: u32,
    part: u32,
    cut: bool,
}

fn split_path(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn main_of(shelf: Shelf, index: usize, path: &str) -> Option<Main> {
    if !video::is_video(path) || shelf == Shelf::Movies && video::is_extra(path) {
        return None;
    }
    let (key, part, cut) = match shelf {
        Shelf::Movies => {
            let m = video::movie(path)?;
            let (title, year) = m.key();
            let year = year.map(|y| y.to_string()).unwrap_or_default();
            (
                (title, year, String::new()),
                m.part.unwrap_or(0),
                m.cut.is_some(),
            )
        }
        Shelf::Shows => {
            // An extra has no code.
            let e = video::episode(path)?;
            // `02 - The Eyes` and `02 - Slow Love` can't be versions of one episode: the
            // number means something else. Only a spelled-out S01E02 is trusted alone.
            let title = match &e.title {
                Some(title) if !video::spells_number(path) => normalize_name(title),
                _ => String::new(),
            };
            ((normalize_name(e.show()?), e.code()?, title), 0, false)
        }
    };
    let lines = video::quality(path)
        .resolution
        .and_then(|r| r.trim_end_matches('p').parse().ok())
        .unwrap_or(0);
    Some(Main {
        index,
        key,
        lines,
        part,
        cut,
    })
}

/// Group the files of a video library: the versions and parts of a movie or episode in
/// one folder, and everything beside them that is theirs: subtitles, `.nfo` files,
/// posters, trailers. Theirs are files named after the video (`Heat.en.srt`,
/// `Subs/Heat/2_English.srt`), and everything in a folder that is the movie's (or one
/// episode's) own: named after it, or for movies, with no other movie in it.
///
/// A file whose content also lies beside another video (the same advert in every release)
/// stays with the video that has it: two movies are never joined through it.
/// Nothing once `cancel` is set (the caller checks it too).
pub(super) fn plan(files: &[FileRef], shelf: Shelf, cancel: &AtomicBool) -> Vec<Group> {
    // Folder → its movies or episodes.
    let mut folders: BTreeMap<&str, BTreeMap<Key, Vec<Main>>> = BTreeMap::new();
    let mut taken = vec![false; files.len()];
    for (i, file) in files.iter().enumerate() {
        if i % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        if let Some(main) = main_of(shelf, i, &file.path) {
            taken[i] = true;
            folders
                .entry(split_path(&file.path).0)
                .or_default()
                .entry(main.key.clone())
                .or_default()
                .push(main);
        }
    }
    let mut groups: Vec<Group> = Vec::new();
    // Stems of the videos per folder, longest first, and the folders with one owner.
    let mut stems: HashMap<&str, Vec<(&str, usize)>> = HashMap::new();
    let mut owned: HashMap<&str, usize> = HashMap::new();
    // The episodes per folder by number; `None`: two with the same.
    let mut codes: HashMap<(&str, &str), Option<usize>> = HashMap::new();
    // Every folder of one show → its first episode.
    let mut firsts: HashMap<&str, Option<(usize, &str)>> = HashMap::new();
    // Folders with movies in folders below them.
    let mut deeper: HashSet<&str> = HashSet::new();
    for dir in folders.keys() {
        let mut dir = *dir;
        while !dir.is_empty() {
            dir = split_path(dir).0;
            if !deeper.insert(dir) {
                break;
            }
        }
    }
    // The items that have a video already, and whose it is. `None`: several movies' or
    // episodes', joined by an older version; they are taken apart.
    let mut holders: HashMap<i64, Option<usize>> = HashMap::new();
    for (dir, by_key) in &mut folders {
        let alone = by_key.len() == 1;
        for ((title, code, _), mains) in by_key {
            // The first part of the plain cut in the best picture stands for the item.
            mains.sort_by(|a, b| {
                (a.part > 1, a.cut, std::cmp::Reverse(a.lines), a.part)
                    .cmp(&(b.part > 1, b.cut, std::cmp::Reverse(b.lines), b.part))
                    .then_with(|| files[a.index].path.cmp(&files[b.index].path))
            });
            let members = mains
                .iter()
                .enumerate()
                .map(|(n, m)| {
                    let role = match (n, m.part) {
                        (0, _) => "main",
                        (_, 0 | 1) => "alt-format",
                        _ => "extra",
                    };
                    (m.index, role)
                })
                .collect();
            for m in mains.iter() {
                if let Some(item) = files[m.index].item {
                    let group = groups.len();
                    holders
                        .entry(item)
                        .and_modify(|g| *g = g.filter(|&g| g == group))
                        .or_insert(Some(group));
                }
                let name = split_path(&files[m.index].path).1;
                stems
                    .entry(dir)
                    .or_default()
                    .push((video::stem(name), groups.len()));
            }
            if shelf == Shelf::Shows {
                let group = groups.len();
                codes
                    .entry((dir, code))
                    .and_modify(|g| *g = None)
                    .or_insert(Some(group));
                let mut around = *dir;
                while !around.is_empty() {
                    firsts
                        .entry(around)
                        .and_modify(|first| *first = first.filter(|(_, show)| show == title))
                        .or_insert(Some((group, title)));
                    around = split_path(around).0;
                }
            }
            let name = split_path(dir).1;
            let only = shelf == Shelf::Movies
                && !name.is_empty()
                && !video::is_junk(name)
                && !deeper.contains(dir);
            if alone && (only || is_own_folder(shelf, name, title, code)) {
                owned.insert(dir, groups.len());
            }
            groups.push(Group::of(members));
        }
    }
    for list in stems.values_mut() {
        list.sort_by_key(|(stem, _)| std::cmp::Reverse(stem.len()));
    }
    let join = |groups: &mut Vec<Group>, i: usize, group: usize| {
        let holder = files[i].item.and_then(|item| holders.get(&item));
        if holder.is_none_or(|h| h.is_none_or(|h| h == group)) {
            groups[group].members.push((i, "extra"));
        }
    };
    let mut rest: Vec<usize> = Vec::new();
    // A show's extras are items of their own, with what is named after them.
    let mut extras: HashMap<&str, Vec<(&str, usize)>> = HashMap::new();
    for (i, file) in files.iter().enumerate() {
        if i % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        if taken[i] {
            continue;
        }
        let is_video = video::is_video(&file.path);
        let numbers = (!is_video).then_some(&codes);
        if let Some(group) = owner(&file.path, &stems, &owned, numbers) {
            join(&mut groups, i, group);
        } else if shelf == Shelf::Shows && is_video && video::is_show_extra(&file.path) {
            let (dir, name) = split_path(&file.path);
            let list = extras.entry(dir).or_default();
            list.push((video::stem(name), groups.len()));
            groups.push(Group::of(vec![(i, "main")]));
        } else if !is_video {
            rest.push(i);
        }
    }
    for i in rest {
        let path = files[i].path.as_str();
        let (dir, name) = split_path(path);
        let named = extras.get(dir).and_then(|list| {
            list.iter()
                .filter(|(stem, _)| video::companion_suffix(stem, name).is_some())
                .max_by_key(|(stem, _)| stem.len())
        });
        if let Some(&(_, group)) = named {
            join(&mut groups, i, group);
            continue;
        }
        // Pictures and notes about a season or the whole show go with its first episode
        // (and stay where they are when it is filed). A subtitle for no episode is shown.
        if shelf != Shelf::Shows || video::is_subtitle(path) {
            continue;
        }
        // What the `.nfo` of an episode that is not there says is not about the first one.
        if path.to_lowercase().ends_with(".nfo") && video::companion_number(dir, name).is_some() {
            continue;
        }
        let mut around = dir;
        while !around.is_empty() {
            if let Some(first) = firsts.get(around) {
                if let Some((group, _)) = first {
                    join(&mut groups, i, *group);
                }
                break;
            }
            around = split_path(around).0;
        }
    }
    // The first keeps the item, every other gets one of its own.
    let mut kept: HashSet<i64> = HashSet::new();
    for group in &mut groups {
        let shared = group.members.iter().find_map(|&(i, _)| {
            let item = files[i].item.filter(|_| taken[i] && files[i].groupable)?;
            holders
                .get(&item)
                .is_some_and(Option::is_none)
                .then_some(item)
        });
        group.take_out = shared.is_some_and(|item| !kept.insert(item));
    }
    groups.retain(|g| g.members.len() > 1 || g.take_out);
    groups
}

/// Which video each file of `paths` belongs to, copies included: path → its video's path.
pub(crate) fn companions(paths: &[String], shelf: Shelf) -> HashMap<String, String> {
    let files: Vec<FileRef> = paths
        .iter()
        .map(|path| FileRef {
            hash: crate::hash::ContentHash([0; 32]),
            path: path.clone(),
            groupable: true,
            attachable: true,
            item: None,
        })
        .collect();
    let mut out = HashMap::new();
    for group in plan(&files, shelf, &AtomicBool::new(false)) {
        let main = &files[group.members[0].0].path;
        for (i, _) in &group.members[1..] {
            out.insert(files[*i].path.clone(), main.clone());
        }
    }
    out
}

/// Whether the folder `name` is there for this one movie or episode, so everything in
/// it is the movie's.
fn is_own_folder(shelf: Shelf, name: &str, title: &str, code: &str) -> bool {
    match shelf {
        // Read as a movie of its own: `Inception (2010)`, `Inception.2010.1080p-GRP`.
        Shelf::Movies => video::movie(name).is_some_and(|m| {
            let (folder, year) = m.key();
            let year = year.map(|y| y.to_string());
            folder == title && year.is_none_or(|y| code.is_empty() || y == code)
        }),
        // `The.Wire.S01E02.1080p-GRP/`, never a season or show folder.
        Shelf::Shows => {
            video::episode(&format!("{name}.mkv"))
                .is_some_and(|e| e.code().as_deref() == Some(code))
                || video::episode_folder(name)
                    .is_some_and(|n| code.ends_with(&format!("E{n:02}")) && !code.contains("-E"))
        }
    }
}

/// The group a file beside videos belongs to: the video it is named after, looking
/// outwards from its folder, else the one its folder is for, else (`codes`) the episode
/// whose number it has.
fn owner(
    path: &str,
    stems: &HashMap<&str, Vec<(&str, usize)>>,
    owned: &HashMap<&str, usize>,
    codes: Option<&HashMap<(&str, &str), Option<usize>>>,
) -> Option<usize> {
    let mut dir = split_path(path).0;
    loop {
        // The file's name and the folders on the way to it (`Subs/Heat/2_English.srt`).
        let below = path[dir.len()..].trim_start_matches('/');
        let named = stems.get(dir).and_then(|list| {
            list.iter().find(|(stem, _)| {
                below
                    .split('/')
                    .any(|name| video::companion_suffix(stem, name).is_some())
            })
        });
        if let Some(&(_, group)) = named {
            return Some(group);
        }
        if let Some(&group) = owned.get(dir) {
            return Some(group);
        }
        if let Some(codes) = codes.filter(|c| !c.is_empty() && stems.contains_key(dir)) {
            let number = video::companion_number(dir, split_path(path).1).and_then(|n| n.code());
            if let Some(Some(group)) = number.as_deref().and_then(|code| codes.get(&(dir, code))) {
                return Some(*group);
            }
        }
        // Another movie's or episode's folder between: not a companion of one above.
        if dir.is_empty() || stems.contains_key(dir) {
            return None;
        }
        dir = split_path(dir).0;
    }
}

fn find<'a>(signals: &'a [Signal], source: &str, key: &str) -> Option<&'a str> {
    signals
        .iter()
        .find(|s| s.source == source && s.key == key)
        .map(|s| s.value.trim())
        .filter(|v| !v.is_empty())
}

/// A look-up's value for `key`, the surest first.
fn looked_up<'a>(signals: &'a [Signal], key: &str) -> Option<&'a str> {
    signals
        .iter()
        .filter(|s| s.key == key && s.source.starts_with(PROVIDER_PREFIX))
        .max_by(|a, b| a.confidence.total_cmp(&b.confidence))
        .map(|s| s.value.trim())
        .filter(|v| !v.is_empty())
}

fn year(text: Option<&str>) -> Option<i64> {
    text.and_then(|t| t.get(..4)).and_then(|y| y.parse().ok())
}

/// Candidates in the order they are offered: the first spelling of a name wins.
struct Cands<'v> {
    vocab: &'v Vocab,
    out: Vec<Cand>,
}

impl Cands<'_> {
    fn push(&mut self, level: &str, value: &str, conf: f64, source: &str) {
        let Some(level) = self.vocab.level_of(level) else {
            return;
        };
        if self.vocab.key(level, value).is_empty() {
            return;
        }
        self.out.push(Cand {
            level,
            value: CandValue::Text,
            conf,
            source: source.to_owned(),
            raw: value.to_owned(),
        });
    }

    /// Values a source gives a level of the library by name: the user's corrections,
    /// look-ups.
    fn named(&mut self, signals: &[Signal], from: impl Fn(&str) -> bool) {
        for s in signals.iter().filter(|s| from(&s.source)) {
            self.push(&s.key, s.value.trim(), s.confidence, &s.source);
        }
    }
}

/// The evidence for one movie, episode or extra. `input.signals` holds the main video's
/// signals and those of the `.nfo` files grouped with it.
pub(super) fn build(vocab: &Vocab, shelf: Shelf, input: &ItemInput<'_>) -> Evidence {
    let signals = input.signals;
    let is_video = video::is_video(input.path);
    let mut cands = Cands {
        vocab,
        out: Vec::new(),
    };
    let mut fields = Map::new();
    let mut set = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            fields.insert(key.to_owned(), value);
        }
    };
    cands.named(signals, |s| s == SOURCE_USER);
    let (title, clear) = match shelf {
        Shelf::Movies => {
            // A subtitle or a trailer on its own names no movie.
            let named = (is_video && !video::is_extra(input.path))
                .then(|| video::movie(input.path))
                .flatten();
            set(
                "cut",
                named.as_ref().and_then(|m| m.cut.clone()).map(Value::from),
            );
            let nfo = find(signals, SOURCE_NFO, "title");
            // What else says about the same title gives the year a file name leaves out.
            let same = |title: Option<&str>| {
                title.is_some_and(|t| {
                    named
                        .as_ref()
                        .is_some_and(|m| normalize_name(&m.title) == normalize_name(t))
                })
            };
            let nfo_year = year(find(signals, SOURCE_NFO, "year"));
            let online = looked_up(signals, "title");
            let online_year = year(looked_up(signals, "year"));
            let file_year = named.as_ref().and_then(|m| m.year);
            let known_year = file_year
                .or(nfo_year.filter(|_| same(nfo)))
                .or(online_year.filter(|_| same(online)));
            if let Some(title) = nfo {
                let place = video::place_name(title, nfo_year.or(known_year));
                cands.push(MOVIE, &place, 0.95, SOURCE_NFO);
            }
            cands.named(signals, |s| s.starts_with(PROVIDER_PREFIX));
            if let Some(m) = &named {
                let source = if m.from_folder {
                    SOURCE_PATH
                } else {
                    SOURCE_FILENAME
                };
                let conf = if known_year.is_some() { 0.9 } else { 0.7 };
                let place = video::place_name(&m.title, known_year);
                cands.push(MOVIE, &place, conf, source);
            }
            set(
                "year",
                known_year.or(nfo_year).or(online_year).map(Value::from),
            );
            let clear = named.as_ref().is_some_and(|m| m.year.is_some());
            (nfo.map(str::to_owned).or(named.map(|m| m.title)), clear)
        }
        Shelf::Shows => {
            let named = is_video.then(|| video::episode(input.path)).flatten();
            let nfo_show = find(signals, SOURCE_NFO, "show_title");
            let nfo_number = |key| find(signals, SOURCE_NFO, key).and_then(|v| v.parse().ok());
            // The name first: libraries number episodes their own way (DVD order), and
            // the double episodes a `.nfo` knows only half of.
            let mut number = named.as_ref().map(|e| e.number.clone());
            let guessed = named.as_ref().is_some_and(|e| e.guessed);
            if let (true, Some(season), Some(first)) = (
                number.is_none() || guessed,
                nfo_number("season_number"),
                nfo_number("episode_number"),
            ) {
                number = Some(video::Number::Episode {
                    season,
                    first,
                    last: first,
                });
            }
            if let Some(show) = nfo_show {
                // The folder's year tells two shows of one name apart.
                let folder = named
                    .as_ref()
                    .and_then(|e| e.show())
                    .filter(|f| video::same_show(f, show));
                cands.push(SHOW, folder.unwrap_or(show), 0.95, SOURCE_NFO);
            }
            cands.named(signals, |s| s.starts_with(PROVIDER_PREFIX));
            let mut sure = nfo_show.is_some();
            if let Some(e) = &named {
                // The show's folder, unless the file name knows better (a genre folder).
                let agree = match (&e.folder_show, &e.file_show) {
                    (Some(folder), Some(file)) => video::agrees(file, folder),
                    _ => false,
                };
                sure |= agree || e.season_folder || e.folder_show.is_none();
                if let Some(folder) = &e.folder_show {
                    if agree || e.season_folder || e.file_show.is_none() {
                        cands.push(SHOW, folder, 0.9, SOURCE_PATH);
                    }
                }
                if let Some(file) = e.file_show.as_ref().filter(|_| !agree) {
                    // "GoT S01E01" under "Game of Thrones/Season 1": the folder counts.
                    let conf = if e.season_folder { 0.3 } else { 0.85 };
                    cands.push(SHOW, file, conf, SOURCE_FILENAME);
                }
            }
            if let Some(number) = &number {
                let season = match number {
                    video::Number::Episode { season, .. } => {
                        set("season_number", Some(Value::from(*season)));
                        video::season_name(*season)
                    }
                    video::Number::Date(date) => format!("Season {}", &date[..4]),
                    video::Number::Extra => video::EXTRAS.to_owned(),
                };
                if let video::Number::Episode { first, .. } = number {
                    set("episode", Some(Value::from(*first)));
                }
                let conf = if guessed { 0.6 } else { 0.95 };
                cands.push(SEASON, &season, conf, SOURCE_FILENAME);
            }
            let code = number.as_ref().and_then(video::Number::code);
            set("code", code.clone().map(Value::from));
            let aired = find(signals, SOURCE_NFO, "aired").or(looked_up(signals, "aired"));
            set("aired", aired.map(Value::from));
            set("year", year(aired).map(Value::from));
            let extra = number == Some(video::Number::Extra);
            let title = find(signals, SOURCE_NFO, "title")
                .filter(|_| !extra)
                .or(named.as_ref().and_then(|e| e.title.as_deref()))
                .or(looked_up(signals, "episode_title"))
                .map(str::to_owned);
            set("episode_title", title.clone().map(Value::from));
            let show = cands
                .out
                .iter()
                .filter(|c| c.level == 0)
                .max_by(|a, b| a.conf.total_cmp(&b.conf))
                .map(|c| c.raw.clone());
            let full = show
                .map(|show| video::episode_title(&show, code.as_deref(), title.as_deref()))
                .or(title);
            (full, sure && number.is_some() && !guessed)
        }
    };
    let runtime = find(signals, SOURCE_NFO, "runtime").or(looked_up(signals, "runtime"));
    set("runtime", runtime.map(Value::from));

    let rejected_path = find(signals, SOURCE_USER, "rejected_path").map(str::to_owned);
    let strength = (0..vocab.levels.len())
        .map(|l| {
            cands
                .out
                .iter()
                .filter(|c| c.level == l)
                .map(|c| c.conf)
                .fold(0.0, f64::max)
        })
        .sum();
    Evidence {
        item_id: input.item_id,
        cands: cands.out,
        fields,
        title,
        series_raw: None,
        rejected_path,
        texts: Vec::new(),
        strength,
        parents: BTreeMap::new(),
        clear,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::ContentHash;

    /// The groups of `paths` as `main + others`, by path.
    fn grouped(shelf: Shelf, paths: &[&str]) -> Vec<Vec<String>> {
        let files: Vec<FileRef> = paths
            .iter()
            .enumerate()
            .map(|(i, path)| FileRef {
                hash: ContentHash([i as u8; 32]),
                path: (*path).to_owned(),
                groupable: true,
                attachable: true,
                item: Some(i as i64),
            })
            .collect();
        plan(&files, shelf, &AtomicBool::new(false))
            .into_iter()
            .map(|g| {
                g.members
                    .iter()
                    .map(|(i, role)| format!("{role}:{}", paths[*i]))
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_movie_folder_is_one_movie() {
        let groups = grouped(
            Shelf::Movies,
            &[
                "Heat (1995)/Extras/Making of.mkv",
                "Heat (1995)/Heat (1995) - 1080p.mkv",
                "Heat (1995)/Heat (1995) - 2160p.mkv",
                "Heat (1995)/Subs/English.srt",
                "Heat (1995)/heat-trailer.mp4",
                "Heat (1995)/movie.nfo",
                "Heat (1995)/poster.jpg",
            ],
        );
        assert_eq!(
            groups,
            [[
                "main:Heat (1995)/Heat (1995) - 2160p.mkv",
                "alt-format:Heat (1995)/Heat (1995) - 1080p.mkv",
                "extra:Heat (1995)/Extras/Making of.mkv",
                "extra:Heat (1995)/Subs/English.srt",
                "extra:Heat (1995)/heat-trailer.mp4",
                "extra:Heat (1995)/movie.nfo",
                "extra:Heat (1995)/poster.jpg",
            ]]
        );
    }

    #[test]
    fn loose_movies_take_only_files_named_after_them() {
        let groups = grouped(
            Shelf::Movies,
            &[
                "Alien (1979).en.srt",
                "Alien (1979).mkv",
                "Aliens (1986)-poster.jpg",
                "Aliens (1986).cd1.avi",
                "Aliens (1986).cd2.avi",
                "Heat (1995).mkv",
                "poster.jpg",
            ],
        );
        assert_eq!(
            groups,
            [
                vec!["main:Alien (1979).mkv", "extra:Alien (1979).en.srt"],
                vec!["main:Aliens (1986).cd1.avi", "extra:Aliens (1986).cd2.avi"],
            ]
        );
    }

    #[test]
    fn a_folder_with_one_movie_is_its_own_whatever_its_name() {
        let groups = grouped(
            Shelf::Movies,
            &[
                "Audition 1999 720p/Audition [Odishon] (1999).mp4",
                "Audition 1999 720p/Subtitles/Greek.srt",
                "Audition 1999 720p/read me.nfo",
                "Box/Alien (1979).mkv",
                "Box/Aliens (1986)/Aliens (1986).mkv",
                "Box/box.jpg",
                "Movies/Heat (1995).mkv",
                "Movies/scan.jpg",
                "Two/A (2001).mkv",
                "Two/B (2002).mkv",
                "Two/both.jpg",
            ],
        );
        assert_eq!(
            groups,
            [[
                "main:Audition 1999 720p/Audition [Odishon] (1999).mp4",
                "extra:Audition 1999 720p/Subtitles/Greek.srt",
                "extra:Audition 1999 720p/read me.nfo",
            ]]
        );
    }

    #[test]
    fn episodes_take_their_subtitles_and_stay_apart() {
        let groups = grouped(
            Shelf::Shows,
            &[
                "Dark/Season 1/Dark S01E01.de.srt",
                "Dark/Season 1/Dark S01E01.mkv",
                "Dark/Season 1/Dark S01E02-thumb.jpg",
                "Dark/Season 1/Dark S01E02.mkv",
                "Dark/Season 1/Dark S01E03.mkv",
                "Dark/Season 1/Subs/Dark S01E03/2_English.srt",
                "Dark/Season 1/notes.nfo",
                "Dark/Season 1/Dark S01E09.nfo",
                "Dark/Season 1/Dark S01E09.de.srt",
                "Dark.S01E04.720p-GRP/dark.104.mkv",
                "Dark.S01E04.720p-GRP/grp.nfo",
            ],
        );
        assert_eq!(
            groups,
            [
                vec![
                    "main:Dark.S01E04.720p-GRP/dark.104.mkv",
                    "extra:Dark.S01E04.720p-GRP/grp.nfo"
                ],
                vec![
                    "main:Dark/Season 1/Dark S01E01.mkv",
                    "extra:Dark/Season 1/Dark S01E01.de.srt",
                    "extra:Dark/Season 1/notes.nfo"
                ],
                vec![
                    "main:Dark/Season 1/Dark S01E02.mkv",
                    "extra:Dark/Season 1/Dark S01E02-thumb.jpg"
                ],
                vec![
                    "main:Dark/Season 1/Dark S01E03.mkv",
                    "extra:Dark/Season 1/Subs/Dark S01E03/2_English.srt"
                ],
            ]
        );
    }
}
