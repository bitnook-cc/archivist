//! Movies and TV episodes: what a video's path says about it (design §6.7).
//!
//! Names come in two flavours, often mixed: tidy ones (`The Wire/Season 1/The Wire -
//! S01E02 - The Detail.mkv`) and release names (`The.Wire.S01E02.1080p.BluRay.x264-GRP`).
//! Both are read the same way: the words up to the year, the episode number or the first
//! technical word are the title, the rest says how the video was made.
//!
//! A library holds movies or shows, by its levels ([`Shelf::of`]). Everything here works
//! on library-relative paths only and never opens a file.

use crate::ontology::normalize::normalize_name;
use regex::Regex;
use std::sync::OnceLock;

/// File extensions of videos.
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mkv", "mp4", "m4v", "avi", "mov", "webm", "wmv", "mpg", "mpeg", "ts", "m2ts", "flv", "ogv",
    "divx",
];
/// File extensions of subtitles.
pub const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "ass", "ssa", "sub", "idx", "vtt", "sup"];

/// The level of a movie library ([`Shelf::Movies`]).
pub const MOVIE: &str = "movie";
/// The outer level of a TV library ([`Shelf::Shows`]).
pub const SHOW: &str = "show";
/// The inner level of a TV library.
pub const SEASON: &str = "season";
/// The season of episodes numbered 0 (Christmas specials, pilots).
pub const SPECIALS: &str = "Specials";
/// The season of videos in a show that are no episodes (interviews, bloopers).
pub const EXTRAS: &str = "Extras";

/// What a library of videos holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shelf {
    Movies,
    Shows,
}

impl Shelf {
    /// By the library's levels; `None`: not a library of videos.
    pub fn of<'a>(levels: impl IntoIterator<Item = &'a str>) -> Option<Shelf> {
        levels.into_iter().find_map(|level| match level {
            MOVIE => Some(Shelf::Movies),
            SHOW => Some(Shelf::Shows),
            _ => None,
        })
    }

    pub(crate) fn of_schema(schema: &crate::library::Schema) -> Option<Shelf> {
        Shelf::of(schema.levels.iter().map(String::as_str))
    }
}

/// How a video was made, as its name says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Quality {
    /// `2160p`, `1080p`, …
    pub resolution: Option<String>,
    pub hdr: bool,
    /// `BluRay`, `WEB`, `DVD`, `TV`.
    pub source: Option<String>,
}

impl Quality {
    /// `2160p HDR BluRay`.
    pub fn label(&self) -> Option<String> {
        let parts: Vec<&str> = [
            self.resolution.as_deref(),
            self.hdr.then_some("HDR"),
            self.source.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join(" "))
    }
}

/// A movie, as its path names it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Movie {
    pub title: String,
    pub year: Option<i64>,
    /// `Director's Cut`, `Extended`, …
    pub cut: Option<String>,
    pub quality: Quality,
    /// Number of a movie split over several files (`cd1`).
    pub part: Option<u32>,
    /// The title and year come from the movie's own folder.
    pub from_folder: bool,
}

impl Movie {
    /// The movie's place: `Inception (2010)`.
    pub fn place(&self) -> String {
        place_name(&self.title, self.year)
    }

    /// Equal for files of the same movie.
    pub(crate) fn key(&self) -> (String, Option<i64>) {
        (normalize_name(&self.title), self.year)
    }
}

/// `Inception (2010)`, or the title alone.
pub fn place_name(title: &str, year: Option<i64>) -> String {
    match year {
        Some(year) if !title.ends_with(&format!("({year})")) => format!("{title} ({year})"),
        _ => title.to_owned(),
    }
}

/// `Inception (2010)` → `Inception`, 2010.
pub fn split_place(place: &str) -> (String, Option<i64>) {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = regex(&RE, r"^(.+?)\s*\(((?:18|19|20)\d\d)\)$");
    match re.captures(place.trim()) {
        Some(c) => (c[1].to_owned(), c[2].parse().ok()),
        None => (place.trim().to_owned(), None),
    }
}

/// How an episode is numbered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Number {
    /// Season, first and last episode (the same, but for a double episode).
    Episode { season: u32, first: u32, last: u32 },
    /// A daily show: `2024-05-06`.
    Date(String),
    /// Not an episode: an interview, bloopers.
    Extra,
}

/// A TV episode, as its path names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Episode {
    /// The show by the folder (`The Wire/Season 1/…`), with its year when it has one.
    pub folder_show: Option<String>,
    /// The show by the file name.
    pub file_show: Option<String>,
    pub number: Number,
    pub title: Option<String>,
    pub quality: Quality,
    /// The season comes from a season folder, so the folder above it is the show.
    pub season_folder: bool,
    /// The number was guessed from a bare number (`Show - 05`).
    pub guessed: bool,
}

impl Episode {
    /// The season's name: `Season 01`, `Specials`, `Season 2024`, `Extras`.
    pub fn season(&self) -> String {
        match &self.number {
            Number::Episode { season, .. } => season_name(*season),
            Number::Date(date) => format!("Season {}", &date[..4]),
            Number::Extra => EXTRAS.to_owned(),
        }
    }

    /// `S01E02`, `S01E02-E03`, `2024-05-06`; `None` for an extra.
    pub fn code(&self) -> Option<String> {
        self.number.code()
    }

    /// The show both names agree on, else the likelier one: the folder above a season
    /// folder, else the file name.
    pub fn show(&self) -> Option<&str> {
        match (&self.folder_show, &self.file_show) {
            (Some(folder), Some(file)) if self.season_folder || same_show(folder, file) => {
                Some(folder)
            }
            (_, Some(file)) => Some(file),
            (folder, None) => folder.as_deref(),
        }
    }
}

impl Number {
    pub fn code(&self) -> Option<String> {
        match self {
            Number::Episode {
                season,
                first,
                last,
            } => Some(if last > first {
                format!("S{season:02}E{first:02}-E{last:02}")
            } else {
                format!("S{season:02}E{first:02}")
            }),
            Number::Date(date) => Some(date.clone()),
            Number::Extra => None,
        }
    }
}

/// `Season 01`; 0 is [`SPECIALS`].
pub fn season_name(season: u32) -> String {
    if season == 0 {
        SPECIALS.to_owned()
    } else {
        format!("Season {season:02}")
    }
}

/// `The Wire S01E02 - The Detail`: an episode's title in lists.
pub fn episode_title(show: &str, code: Option<&str>, title: Option<&str>) -> String {
    let (show, _) = split_place(show);
    let head = match code {
        Some(code) => format!("{show} {code}"),
        None => show,
    };
    match title.map(str::trim).filter(|t| !t.is_empty()) {
        Some(title) => format!("{head} - {title}"),
        None => head,
    }
}

/// Whether two show names are the same show (a year only one of them has aside).
pub(crate) fn same_show(a: &str, b: &str) -> bool {
    let ((a, year_a), (b, year_b)) = (split_place(a), split_place(b));
    normalize_name(&a) == normalize_name(&b)
        && (year_a == year_b || year_a.is_none() || year_b.is_none())
}

fn regex<'a>(cell: &'a OnceLock<Regex>, pattern: &str) -> &'a Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid regex"))
}

fn split_path(path: &str) -> (&str, &str) {
    // An additional folder of the library is not a folder around the video.
    let path = crate::folders::inner(path);
    path.rsplit_once('/').unwrap_or(("", path))
}

/// A file name without its extension.
pub(crate) fn stem(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    }
}

fn extension(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => name[i + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// Whether `path` is a video, by its extension.
pub fn is_video(path: &str) -> bool {
    VIDEO_EXTENSIONS.contains(&extension(split_path(path).1).as_str())
}

/// Folders of a movie or season whose files belong to it without being it.
const EXTRA_DIRS: &[&str] = &[
    "extras",
    "extra",
    "bonus",
    "bonus features",
    "special features",
    "featurettes",
    "featurette",
    "behind the scenes",
    "deleted scenes",
    "interviews",
    "scenes",
    "shorts",
    "trailers",
    "trailer",
    "clips",
    "sample",
    "samples",
    "other",
];

/// Endings that mark a video as an extra of the one it is named after.
const EXTRA_SUFFIXES: &[&str] = &[
    "trailer",
    "sample",
    "featurette",
    "behindthescenes",
    "deleted",
    "interview",
    "scene",
    "short",
    "clip",
    "other",
];

/// Whether the video at `path` is an extra: in an `Extras/` folder, or named
/// `…-trailer`, `sample`.
pub(crate) fn is_extra(path: &str) -> bool {
    let (dir, name) = split_path(path);
    if dir
        .split('/')
        .any(|c| EXTRA_DIRS.contains(&normalize_name(c).as_str()))
    {
        return true;
    }
    let stem = stem(name).to_lowercase();
    EXTRA_SUFFIXES.iter().any(|suffix| {
        stem.strip_suffix(suffix).is_some_and(|rest| {
            // `sample.mkv`, `foo-trailer.mkv`; not "The Interview.mkv".
            (rest.is_empty() && matches!(*suffix, "sample" | "trailer"))
                || rest.ends_with('-')
                || (*suffix == "sample" && rest.ends_with(['.', '_']))
        })
    })
}

/// Folder names that name no movie or show.
const JUNK: &[&str] = &[
    "tv",
    "tv shows",
    "tv series",
    "tv show",
    "television",
    "shows",
    "series",
    "movies",
    "movie",
    "films",
    "film",
    "video",
    "videos",
    "media",
    "anime",
    "cartoons",
    "documentaries",
    "docs",
    "kids",
    "4k",
    "uhd",
    "hd",
    "sd",
    "1080p",
    "2160p",
    "720p",
    "bluray",
    "dvd",
    "dvds",
    "subs",
    "subtitles",
    "complete",
];

fn is_junk(name: &str) -> bool {
    JUNK.contains(&normalize_name(name).as_str()) || crate::analyze::is_junk_folder(name)
}

/// The newest year a video can be from (a little into the future: announced movies).
fn newest_year() -> i64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    1970 + i64::try_from(secs / 31_556_952).unwrap_or(0) + 2
}

/// Words that never belong to a title: everything from the first one on is technical.
fn technical() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(
        &RE,
        r"(?ix)(?:^|[\s.\[(\-])(
            (?:480|540|576|720|1080|1440|2160|4320)[pi] | 4k | uhd
          | blu-?ray | bd-?rip | br-?rip | bd-?remux | web-?dl | web-?rip | hdtv | pdtv | dvd-?rip
          | dvd-?scr | dvd[59r] | hd-?rip | hd-?ts | remux
          | [xh][\s.]?26[45] | hevc | xvid | divx | av1 | avc
          | aac(?:\d.*)? | ac3 | e-?ac-?3 | dts(?:-?hd)? | ddp?\s?[257][\s.][01] | truehd | atmos | flac
          | hdr(?:10\+?)? | dovi | 8bit | 10bit
        )(?:$|[\s.\])\-])",
    )
}

fn cut_words() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(
        &RE,
        r"(?ix)\b(
            director'?s(?:\s(?:cut|edition))? | (?:the\s)?final\scut | extended(?:\s(?:cut|edition|version))?
          | unrated(?:\s(?:cut|edition|version))? | uncut | theatrical(?:\s(?:cut|edition|version))?
          | ultimate\s(?:cut|edition) | special\sedition | collector'?s\sedition
          | (?:\d+th\s)?anniversary\sedition | remastered | imax(?:\sedition)?
        )\b",
    )
}

/// The one spelling of a cut (`directors cut` → `Director's Cut`).
fn cut_name(text: &str) -> String {
    let lower = text.to_lowercase();
    if lower.starts_with("director") {
        return "Director's Cut".to_owned();
    }
    for word in ["extended", "unrated", "uncut", "theatrical", "remastered"] {
        if lower.starts_with(word) {
            return format!("{}{}", word[..1].to_uppercase(), &word[1..]);
        }
    }
    if lower.starts_with("imax") {
        return "IMAX".to_owned();
    }
    lower
        .trim_start_matches("the ")
        .split_whitespace()
        .map(|w| format!("{}{}", w[..1].to_uppercase(), &w[1..]))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A name with `.` and `_` as spaces (a release name; one with spaces keeps the dots of
/// `Mr. Robot`, `Vol. 2`), without `[Group]` in front, `{tmdb-27205}` and web addresses.
fn spaced(stem: &str) -> String {
    static IDS: OnceLock<Regex> = OnceLock::new();
    static GROUP: OnceLock<Regex> = OnceLock::new();
    static SITE: OnceLock<Regex> = OnceLock::new();
    let text = regex(
        &IDS,
        r"(?i)[\[{](?:imdb|tmdb|tvdb)(?:id)?[-=][^\]}]*[\]}]|\[tt\d+\]",
    )
    .replace_all(stem, " ");
    let text = regex(&SITE, r"(?i)^\s*\[?\s*www\.[^\s\]]+\s*\]?\s*-?\s*").replace(&text, "");
    let text = regex(&GROUP, r"^\s*\[[^\]]*\]\s*(\S)").replace(&text, "$1");
    let mut out = text.replace('_', " ");
    if !out.trim().contains(' ') || out.matches('.').count() > out.matches(' ').count() {
        out = out.replace('.', " ");
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn quality_of(text: &str) -> Quality {
    static RES: OnceLock<Regex> = OnceLock::new();
    static HDR: OnceLock<Regex> = OnceLock::new();
    static SOURCE: OnceLock<Regex> = OnceLock::new();
    let resolution = regex(
        &RES,
        r"(?i)(?:^|[^a-z0-9])(?:(480|540|576|720|1080|1440|2160|4320)[pi]|(4k|uhd))(?:$|[^a-z0-9])",
    )
    .captures(text)
    .map(|c| match c.get(1) {
        Some(lines) => format!("{}p", lines.as_str()),
        None => "2160p".to_owned(),
    });
    let hdr = regex(
        &HDR,
        r"(?i)(?:^|[^a-z0-9])(?:hdr(?:10\+?)?|dovi|dolby vision)(?:$|[^a-z0-9])",
    )
    .is_match(text);
    let source = regex(
        &SOURCE,
        r"(?ix)(?:^|[^a-z0-9])(?:
            (blu-?ray|bd-?rip|br-?rip|bd-?remux) | (web-?dl|web-?rip|web) | (dvd(?:-?rip|-?scr|[59r])?)
          | (hdtv|pdtv|tv-?rip)
        )(?:$|[^a-z0-9])",
    )
    .captures(text)
    .map(|c| {
        let name = ["BluRay", "WEB", "DVD", "TV"];
        name[(1..5).find(|&i| c.get(i).is_some()).unwrap_or(1) - 1].to_owned()
    });
    Quality {
        resolution,
        hdr,
        source,
    }
}

/// How the video at `path` was made: by its name, else by its folder's.
pub fn quality(path: &str) -> Quality {
    let (dir, name) = split_path(path);
    // The technical part only, so the "web" of "Charlotte's Web" is not a source.
    let read = |text: &str| {
        let text = spaced(text);
        technical()
            .find(&text)
            .map(|m| {
                // A source just before the first sure word (`WEB 1080p`) counts too.
                let from = text[..m.start()]
                    .rfind([' ', '-', '('])
                    .filter(|_| year_in(&text).is_some_and(|(at, ..)| at < m.start()))
                    .unwrap_or(m.start());
                quality_of(&text[from..])
            })
            .unwrap_or_default()
    };
    let own = read(stem(name));
    if own != Quality::default() || is_extra(path) {
        return own;
    }
    read(split_path(dir).1)
}

/// The release year in a name: `(start, end, year)`. One in brackets wins, else the
/// last one that is not the whole title (`1917`, `2001 A Space Odyssey`).
fn year_in(text: &str) -> Option<(usize, usize, i64)> {
    static BRACKETS: OnceLock<Regex> = OnceLock::new();
    static BARE: OnceLock<Regex> = OnceLock::new();
    let newest = newest_year();
    let fits = |year: &str| {
        year.parse::<i64>()
            .ok()
            .filter(|y| (1888..=newest).contains(y))
    };
    let pick = |c: regex::Captures<'_>| {
        let (all, year) = (c.get(0)?, c.get(1)?);
        Some((all.start(), all.end(), fits(year.as_str())?))
    };
    let brackets = regex(&BRACKETS, r"[(\[]((?:18|19|20)\d\d)[)\]]");
    if let Some(found) = brackets.captures_iter(text).filter_map(pick).last() {
        return (found.0 > 0).then_some(found);
    }
    let end = technical().find(text).map_or(text.len(), |m| m.end());
    let bare = regex(&BARE, r"\b((?:18|19|20)\d\d)\b");
    bare.captures_iter(&text[..end])
        .filter_map(pick)
        .filter(|(start, ..)| *start > 0)
        .last()
}

/// A title without the separators and open brackets a cut left at its ends.
fn trim_title(text: &str) -> String {
    text.trim_matches(|c: char| c.is_whitespace() || "-–—_.,:([{".contains(c))
        .trim_end_matches(|c: char| c.is_whitespace() || c == ')' && !text.contains('('))
        .to_owned()
}

/// A movie's name (a file's stem or a folder's name).
fn parse_movie(name: &str) -> Movie {
    static PART: OnceLock<Regex> = OnceLock::new();
    static CUT_TAG: OnceLock<Regex> = OnceLock::new();
    let tagged = regex(&CUT_TAG, r"(?i)\{edition-([^}]+)\}")
        .captures(name)
        .map(|c| c[1].trim().to_owned());
    let name = regex(&CUT_TAG, "").replace_all(name, " ");
    let mut text = spaced(&name);
    // `cd1`, `disc 2`: the number of a movie in several files.
    let part = regex(
        &PART,
        r"(?i)[\s.\-(\[]+(?:cd|disc|disk|pt)\s?([1-9])\b[)\]]?",
    );
    let mut number = None;
    if let Some(c) = part.captures(&text) {
        let all = c.get(0).expect("whole match");
        number = c[1].parse().ok();
        text = format!("{} {}", &text[..all.start()], &text[all.end()..]);
    }
    let year = year_in(&text);
    let tech = technical().find(&text).map(|m| m.start());
    let end = [year.map(|y| y.0), tech]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(text.len());
    let (mut head, tail) = (text[..end].to_owned(), &text[end..]);
    let mut cut = tagged.or_else(|| cut_words().captures(tail).map(|c| cut_name(&c[1])));
    if cut.is_none() {
        // `Blade Runner The Final Cut`: only at the end of the title, and a single word
        // ("Uncut") only when something technical follows.
        let found = cut_words()
            .find_iter(&head)
            .last()
            .filter(|m| trim_title(&head[m.end()..]).is_empty() && m.start() > 0)
            .filter(|m| !tail.is_empty() || m.as_str().contains(' '))
            .map(|m| (m.start(), cut_name(m.as_str())));
        if let Some((at, name)) = found {
            cut = Some(name);
            head.truncate(at);
        }
    }
    let title = trim_title(&head);
    Movie {
        title: if title.is_empty() {
            trim_title(&text)
        } else {
            title
        },
        year: year.map(|y| y.2),
        cut,
        quality: Quality::default(),
        part: number,
        from_folder: false,
    }
}

/// The movie at `path`: by its own folder when that names one with a year (`Inception
/// (2010)/inc-1080p.mkv`), else by its file name. `None`: neither says anything.
pub fn movie(path: &str) -> Option<Movie> {
    let (dir, name) = split_path(path);
    let mut own = parse_movie(stem(name));
    own.quality = quality(path);
    if normalize_name(&own.title).is_empty() {
        own.title.clear();
    }
    let folder = split_path(dir).1;
    if !folder.is_empty() && !is_junk(folder) {
        let named = parse_movie(folder);
        let same = normalize_name(&named.title) == normalize_name(&own.title);
        let usable = !normalize_name(&named.title).is_empty() && !is_junk(&named.title);
        // A file with a title and year of its own in a folder with another one is one of
        // several (`Alien Collection (1979)/Aliens (1986).mkv`).
        let one_of_several = own.year.is_some()
            && !own.title.is_empty()
            && (!same || (named.year.is_some() && own.year != named.year));
        if usable && !one_of_several && (named.year.is_some() || same) {
            own.title = named.title;
            own.year = named.year.or(own.year);
            own.cut = own.cut.or(named.cut);
            own.from_folder = true;
        }
    }
    (!own.title.is_empty()).then_some(own)
}

/// `Season 1`, `S01`, `Specials` as a whole folder name, or a show's season
/// (`The.Wire.S01.1080p`, `The Wire Season 1`): the show, if named, and the season.
fn season_folder(name: &str) -> Option<(Option<String>, u32)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let text = spaced(name);
    let re = regex(
        &RE,
        r"(?i)^(.*?)[\s\-(\[]*\b(?:(?:season|series|staffel|saison|temporada|stagione|seizoen)\s*(\d{1,4})|s(\d{1,2}))\b",
    );
    if ["specials", "special"].contains(&normalize_name(&text).as_str()) {
        return Some((None, 0));
    }
    // `2. Staffel`, `1st season`.
    static FIRST: OnceLock<Regex> = OnceLock::new();
    let first = regex(
        &FIRST,
        r"(?i)^(\d{1,2})(?:\.|st|nd|rd|th)?\s*(?:season|staffel|saison)$",
    );
    if let Some(c) = first.captures(&text) {
        return Some((None, c[1].parse().ok()?));
    }
    let c = re.captures(&text)?;
    let season = c.get(2).or_else(|| c.get(3))?.as_str().parse().ok()?;
    Some((show_name(&c[1]), season))
}

/// A show's name as found before a number or as a folder: with its year in brackets
/// (`Battlestar Galactica (2004)`), without technical words. `None`: nothing left.
fn show_name(text: &str) -> Option<String> {
    let text = spaced(text);
    let end = technical().find(&text).map_or(text.len(), |m| m.start());
    let text = &text[..end];
    static YEAR: OnceLock<Regex> = OnceLock::new();
    let re = regex(&YEAR, r"^(.+?)[\s\-]*[(\[]((?:19|20)\d\d)[^)\]]*[)\]]");
    let name = match re.captures(text) {
        Some(c) => place_name(&trim_title(&c[1]), c[2].parse().ok()),
        // A year at the end of a release name: `Battlestar.Galactica.2004.S01E01`.
        None => match year_in(text) {
            Some((at, end, year)) if text[end..].trim().is_empty() => {
                place_name(&trim_title(&text[..at]), Some(year))
            }
            _ => trim_title(text),
        },
    };
    (!normalize_name(&name).is_empty()).then_some(name)
}

/// What a file name says about an episode: show, number, title, whether it was guessed.
type Numbered = (Option<String>, Number, Option<String>, bool);

fn numbered(name: &str, season: Option<u32>) -> Option<Numbered> {
    static SXE: OnceLock<Regex> = OnceLock::new();
    static NXN: OnceLock<Regex> = OnceLock::new();
    static WORDS: OnceLock<Regex> = OnceLock::new();
    static DATE: OnceLock<Regex> = OnceLock::new();
    static EP: OnceLock<Regex> = OnceLock::new();
    static LEAD: OnceLock<Regex> = OnceLock::new();
    static TRAIL: OnceLock<Regex> = OnceLock::new();
    let text = spaced(name);
    let number = |c: &regex::Captures<'_>, i: usize| -> Option<u32> {
        c.get(i).and_then(|m| m.as_str().parse().ok())
    };
    let after = |end: usize| -> Option<String> {
        let rest = &text[end..];
        let stop = technical().find(rest).map_or(rest.len(), |m| m.start());
        let title = trim_title(&rest[..stop]);
        (!normalize_name(&title).is_empty()).then_some(title)
    };
    let found = |c: &regex::Captures<'_>, season: u32, first: u32, last: Option<u32>| {
        let all = c.get(0).expect("whole match");
        let last = last
            .filter(|&l| l > first && l - first < 50)
            .unwrap_or(first);
        (
            show_name(&text[..all.start()]),
            Number::Episode {
                season,
                first,
                last,
            },
            after(all.end()),
        )
    };

    // Explicit: S01E02, S01E02E03, S01E02-E03, S01E02-03; 1x02; Season 1 Episode 2.
    let sxe = regex(
        &SXE,
        r"(?i)\bs(\d{1,4})[\s.\-]*e[p.]?\s?(\d{1,4})(?:(?:\s?-?\s?e(\d{1,4}))+|-(\d{1,3}))?\b",
    );
    let nxn = regex(
        &NXN,
        r"(?i)\b(\d{1,2})x(\d{2,3})(?:\s?-\s?(?:\d{1,2}x)?(\d{2,3}))?\b",
    );
    let words = regex(
        &WORDS,
        r"(?i)\b(?:season|staffel|saison)\s*(\d{1,3})[\s,\-]*(?:episode|folge|épisode)\s*(\d{1,4})\b",
    );
    if let Some(c) = sxe.captures(&text) {
        let last = number(&c, 3).or_else(|| number(&c, 4));
        let (show, n, title) = found(&c, number(&c, 1)?, number(&c, 2)?, last);
        return Some((show, n, title, false));
    }
    for re in [nxn, words] {
        if let Some(c) = re.captures(&text) {
            let last = (re.captures_len() > 3).then(|| number(&c, 3)).flatten();
            let (show, n, title) = found(&c, number(&c, 1)?, number(&c, 2)?, last);
            return Some((show, n, title, false));
        }
    }
    // A daily show.
    let date = regex(
        &DATE,
        r"\b((?:19|20)\d\d)[\s.\-](0[1-9]|1[0-2])[\s.\-](0[1-9]|[12]\d|3[01])\b",
    );
    if let Some(c) = date.captures(&text) {
        let all = c.get(0).expect("whole match");
        return Some((
            show_name(&text[..all.start()]),
            Number::Date(format!("{}-{}-{}", &c[1], &c[2], &c[3])),
            after(all.end()),
            false,
        ));
    }
    // `Episode 5`, `Ep05`, `E05`: the season from the folder, else the first.
    let ep = regex(&EP, r"(?i)\b(?:episode|folge|ep|e)[\s.]?(\d{1,4})\b");
    if let Some(c) = ep.captures(&text) {
        let (show, n, title) = found(&c, season.unwrap_or(1), number(&c, 1)?, None);
        return Some((show, n, title, season.is_none()));
    }
    // In a season folder, a number in front: `01 - Pilot`, `102 The Target`.
    let lead = regex(&LEAD, r"^(\d{1,3})(?:$|[\s.\-]+)");
    if let (Some(season), Some(c)) = (season, lead.captures(&text)) {
        let n = number(&c, 1)?;
        let n = if n > 100 && n / 100 == season && n % 100 > 0 {
            n % 100
        } else {
            n
        };
        let (_, n, title) = found(&c, season, n, None);
        return Some((None, n, title, false));
    }
    // `Show - 05`, `Show - 05v2`: numbered through, as anime is.
    let trail = regex(&TRAIL, r"(?i)\s-\s(\d{2,4})(?:v\d)?(?:$|\s)");
    if let Some(c) = trail.captures(&text) {
        let (show, n, title) = found(&c, season.unwrap_or(1), number(&c, 1)?, None);
        return Some((show, n, title, season.is_none()));
    }
    None
}

/// The episode at `path`. `None`: nothing says which show or episode it is.
pub fn episode(path: &str) -> Option<Episode> {
    let (dir, name) = split_path(path);
    let extra = is_extra(path);
    // Folders from the file outwards: extras folders, the season, then the show.
    let mut season = None;
    let mut season_seen = false;
    let mut folder_show = None;
    let mut from_folder: Option<Numbered> = None;
    for folder in dir.split('/').rev().filter(|c| !c.is_empty()) {
        if EXTRA_DIRS.contains(&normalize_name(folder).as_str()) {
            continue;
        }
        // The folder of one episode (`The.Wire.S01E02.1080p-GRP/`).
        if let Some(found) = numbered(folder, None).filter(|f| !f.3) {
            folder_show = folder_show.or_else(|| found.0.clone());
            from_folder = from_folder.or(Some(found));
            continue;
        }
        if !season_seen {
            if let Some((show, number)) = season_folder(folder) {
                season = Some(number);
                season_seen = true;
                if show.is_some() {
                    folder_show = show;
                    break;
                }
                continue;
            }
        }
        if folder_show.is_none() && !is_junk(folder) {
            folder_show = show_name(folder);
        }
        break;
    }
    let own = if extra {
        None
    } else {
        numbered(stem(name), season)
    };
    let (file_show, number, title, guessed) = match (own, from_folder) {
        _ if extra => (
            None,
            Number::Extra,
            Some(trim_title(&spaced(stem(name)))),
            false,
        ),
        (Some(own), Some(folder)) if own.3 => folder,
        (Some(own), folder) => (
            own.0.or_else(|| folder.as_ref().and_then(|f| f.0.clone())),
            own.1,
            own.2.or_else(|| folder.and_then(|f| f.2)),
            own.3,
        ),
        (None, Some(folder)) => folder,
        (None, None) => return None,
    };
    let file_show = file_show.filter(|s| !is_junk(s));
    if folder_show.is_none() && file_show.is_none() {
        return None;
    }
    Some(Episode {
        folder_show,
        file_show,
        number,
        title,
        quality: quality(path),
        season_folder: season_seen,
        guessed,
    })
}

/// The title a video gets from its path alone, for lists.
pub fn title(shelf: Shelf, path: &str) -> Option<String> {
    match shelf {
        Shelf::Movies => movie(path).map(|m| m.title),
        Shelf::Shows => {
            let e = episode(path)?;
            Some(episode_title(
                e.show()?,
                e.code().as_deref(),
                e.title.as_deref(),
            ))
        }
    }
}

/// The year in a movie's name; `None` for episodes and other files.
pub(crate) fn release_year(path: &str) -> Option<i64> {
    if !is_video(path) || episode(path).is_some_and(|e| e.number != Number::Extra && !e.guessed) {
        return None;
    }
    movie(path)?.year
}

/// The date a daily show's episode is numbered by.
pub(crate) fn air_date(path: &str) -> Option<String> {
    match is_video(path).then(|| episode(path)).flatten()?.number {
        Number::Date(date) => Some(date),
        _ => None,
    }
}

/// The folder of the show whose episodes are in `folder`: above a season's or its
/// extras' folder. `None`: loose in the library folder.
pub(crate) fn show_folder(folder: &str) -> Option<String> {
    let (prefix, folder) = crate::folders::split(folder);
    show_folder_in(folder).map(|inside| crate::folders::join(prefix, &inside))
}

fn show_folder_in(mut folder: &str) -> Option<String> {
    loop {
        let (above, name) = split_path(folder);
        if name.is_empty() {
            return None;
        }
        if season_folder(name).is_none() && !EXTRA_DIRS.contains(&normalize_name(name).as_str()) {
            return Some(folder.to_owned());
        }
        if above.is_empty() {
            // `The Wire Season 1/` right in the library.
            return Some(folder.to_owned());
        }
        folder = above;
    }
}

/// The poster of a show in its folder on disk.
pub(crate) fn show_poster(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| ["jpg", "jpeg", "png", "webp"].contains(&extension(n).as_str()))
        .collect();
    ["poster", "folder", "show", "cover"]
        .iter()
        .find_map(|want| {
            names
                .iter()
                .find(|n| stem(n).eq_ignore_ascii_case(want))
                .map(|n| dir.join(n))
        })
}

/// What follows the video stem `stem` in the companion file name `name`: `.en.srt`,
/// `-poster.jpg`. `None`: it is not named after the video.
pub(crate) fn companion_suffix<'a>(stem: &str, name: &'a str) -> Option<&'a str> {
    let rest = name
        .get(..stem.len())
        .and_then(|head| head.eq_ignore_ascii_case(stem).then(|| &name[stem.len()..]))?;
    rest.chars()
        .next()
        .is_none_or(|c| !c.is_alphanumeric())
        .then_some(rest)
}

/// Pictures beside a video that show it, best first: its own (`<stem>-poster.jpg`,
/// `<stem>-thumb.jpg`, `<stem>.jpg`), its folder's (`poster.jpg`, `folder.jpg`,
/// `cover.jpg`, `movie.jpg`), then, for an episode, its season's and its show's one
/// folder up. `list` gives the file names of a folder (`""`: the video's own, `".."`).
pub(crate) fn pictures(
    file: &str,
    folder: &str,
    list: &dyn Fn(&str) -> Vec<String>,
) -> Vec<String> {
    const EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp"];
    let stem = stem(file).to_lowercase();
    let is_picture = |name: &str| EXTENSIONS.contains(&extension(name).as_str());
    let base = |name: &str| self::stem(name).to_lowercase();
    let mut out: Vec<String> = Vec::new();
    let mut take = |prefix: &str, names: &[String], wanted: &[String]| {
        for want in wanted {
            if let Some(name) = names.iter().find(|n| is_picture(n) && base(n) == *want) {
                out.push(format!("{prefix}{name}"));
            }
        }
    };
    let own: Vec<String> = ["-poster", "-cover", "-thumb", "", "-fanart"]
        .iter()
        .map(|s| format!("{stem}{s}"))
        .collect();
    let shared: Vec<String> = ["poster", "folder", "cover", "movie", "show", "default"]
        .map(str::to_owned)
        .to_vec();
    let here = list("");
    take("", &here, &own);
    let season = numbered(&stem, None)
        .and_then(|n| match n.1 {
            Number::Episode { season, .. } if !n.3 => Some(season),
            _ => None,
        })
        .or_else(|| season_folder(folder).map(|(_, s)| s));
    let season_names: Vec<String> = season
        .map(|s| {
            if s == 0 {
                vec![
                    "season-specials-poster".to_owned(),
                    "season00-poster".to_owned(),
                ]
            } else {
                vec![
                    format!("season{s:02}-poster"),
                    format!("season{s}-poster"),
                    format!("season{s:02}"),
                ]
            }
        })
        .unwrap_or_default();
    take("", &here, &season_names);
    take("", &here, &shared);
    if season_folder(folder).is_some() {
        let above = list("..");
        take("../", &above, &season_names);
        take("../", &above, &shared);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(path: &str) -> (String, Option<i64>) {
        let m = movie(path).unwrap_or_else(|| panic!("{path}: nothing found"));
        (m.title, m.year)
    }

    #[test]
    fn movies_by_name() {
        for (path, title, year) in [
            ("Inception (2010).mkv", "Inception", Some(2010)),
            (
                "Inception.2010.1080p.BluRay.x264-GRP.mkv",
                "Inception",
                Some(2010),
            ),
            ("Action/Heat.mkv", "Heat", None),
            ("1917.2019.720p.WEB-DL.mkv", "1917", Some(2019)),
            ("1917.mkv", "1917", None),
            (
                "2001.A.Space.Odyssey.1968.2160p.mkv",
                "2001 A Space Odyssey",
                Some(1968),
            ),
            (
                "Blade Runner 2049 (2017).mkv",
                "Blade Runner 2049",
                Some(2017),
            ),
            (
                "Blade.Runner.2049.1080p.BluRay.mkv",
                "Blade Runner 2049",
                None,
            ),
            (
                "Wonder Woman 1984 (2020) [1080p].mp4",
                "Wonder Woman 1984",
                Some(2020),
            ),
            ("Charlotte's Web (1973).avi", "Charlotte's Web", Some(1973)),
            (
                "Mr. Nobody (2009) {imdb-tt0485947}.mkv",
                "Mr. Nobody",
                Some(2009),
            ),
            (
                "[Grp] Your Name (2016) [BD 1080p].mkv",
                "Your Name",
                Some(2016),
            ),
            ("Movies/Uncut Gems.mkv", "Uncut Gems", None),
            ("Amélie (2001).mkv", "Amélie", Some(2001)),
        ] {
            assert_eq!(m(path), (title.to_owned(), year), "{path}");
        }
    }

    #[test]
    fn a_movie_folder_names_its_movie() {
        assert_eq!(
            m("Inception (2010)/inc-1080p.mkv"),
            ("Inception".into(), Some(2010))
        );
        // Without a year of its own, a folder that says something else is a shelf.
        assert_eq!(m("Thrillers/Heat (1995).mkv"), ("Heat".into(), Some(1995)));
        assert_eq!(
            m("Alien Collection (1979)/Aliens (1986).mkv"),
            ("Aliens".into(), Some(1986))
        );
        assert_eq!(m("Movies 2010/Heat.mkv"), ("Heat".into(), None));
        let same = movie("Heat/Heat.1995.mkv").unwrap();
        assert_eq!((same.year, same.from_folder), (Some(1995), true));
    }

    #[test]
    fn cuts_parts_and_quality() {
        let cut = |p: &str| movie(p).unwrap().cut;
        assert_eq!(
            cut("Blade Runner (1982) - Director's Cut.mkv").as_deref(),
            Some("Director's Cut")
        );
        assert_eq!(
            cut("Aliens (1986) {edition-Special Edition}.mkv").as_deref(),
            Some("Special Edition")
        );
        let final_cut = movie("Blade Runner The Final Cut.mkv").unwrap();
        assert_eq!(final_cut.title, "Blade Runner");
        assert_eq!(final_cut.cut.as_deref(), Some("Final Cut"));
        assert_eq!(movie("Heat (1995) cd2.avi").unwrap().part, Some(2));
        assert_eq!(movie("Heat (1995) - cd1.avi").unwrap().title, "Heat");

        let label = |p: &str| quality(p).label();
        assert_eq!(
            label("Dune.2021.2160p.HDR.BluRay.x265.mkv").as_deref(),
            Some("2160p HDR BluRay")
        );
        assert_eq!(
            label("Dune (2021) - 1080p WEB.mkv").as_deref(),
            Some("1080p WEB")
        );
        assert_eq!(label("Charlotte's Web (1973).mkv"), None);
        assert_eq!(
            label("Dune.2021.720p.WEB-DL/dune.mkv").as_deref(),
            Some("720p WEB")
        );
    }

    fn e(path: &str) -> (String, String, Option<String>) {
        let e = episode(path).unwrap_or_else(|| panic!("{path}: nothing found"));
        (
            e.show().unwrap_or_default().to_owned(),
            e.code().unwrap_or_default(),
            e.title.clone(),
        )
    }

    #[test]
    fn episodes_by_name() {
        for (path, show, code, title) in [
            (
                "The Wire/Season 1/The Wire - S01E02 - The Detail.mkv",
                "The Wire",
                "S01E02",
                Some("The Detail"),
            ),
            (
                "The.Wire.S01E02.The.Detail.1080p.BluRay.x264-GRP.mkv",
                "The Wire",
                "S01E02",
                Some("The Detail"),
            ),
            (
                "TV Shows/The Wire/1x02 - The Detail.avi",
                "The Wire",
                "S01E02",
                Some("The Detail"),
            ),
            (
                "Firefly/Firefly.S01E01E02.Serenity.mkv",
                "Firefly",
                "S01E01-E02",
                Some("Serenity"),
            ),
            (
                "Firefly/Firefly S01E01-E02.mkv",
                "Firefly",
                "S01E01-E02",
                None,
            ),
            (
                "Firefly/Firefly S01E01-02.mkv",
                "Firefly",
                "S01E01-E02",
                None,
            ),
            (
                "Dark/Staffel 2/03 - Gespenster.mkv",
                "Dark",
                "S02E03",
                Some("Gespenster"),
            ),
            (
                "Dark/S01/105 Wahrheiten.mkv",
                "Dark",
                "S01E05",
                Some("Wahrheiten"),
            ),
            (
                "Doctor Who (2005)/Specials/Doctor Who S00E01.mkv",
                "Doctor Who (2005)",
                "S00E01",
                None,
            ),
            (
                "Battlestar.Galactica.2004.S01E01.33.mkv",
                "Battlestar Galactica (2004)",
                "S01E01",
                Some("33"),
            ),
            (
                "[SubGrp] Mushishi - 05 [1080p].mkv",
                "Mushishi",
                "S01E05",
                None,
            ),
            (
                "The Daily Show/The.Daily.Show.2024.05.06.Guest.720p.WEB.mkv",
                "The Daily Show",
                "2024-05-06",
                Some("Guest"),
            ),
            (
                "Lost/Lost Season 3/Lost.S03E01-1080p.mkv",
                "Lost",
                "S03E01",
                None,
            ),
            (
                "Downloads/The.Wire.S02E01.720p.HDTV-GRP/wire.201.mkv",
                "The Wire",
                "S02E01",
                None,
            ),
        ] {
            assert_eq!(
                e(path),
                (show.into(), code.into(), title.map(str::to_owned)),
                "{path}"
            );
        }
    }

    #[test]
    fn a_shelf_folder_is_not_the_show() {
        let found = episode("Drama/The.Wire.S01E02.mkv").unwrap();
        assert_eq!(found.show(), Some("The Wire"));
        assert!(episode("The Wire/notes.mkv").is_none());
        assert!(episode("S01E02.mkv").is_none());
        assert_eq!(
            episode("The Wire/S01E02.mkv").unwrap().show(),
            Some("The Wire")
        );
    }

    #[test]
    fn extras_and_seasons() {
        assert!(is_extra("Heat (1995)/Trailers/one.mkv"));
        assert!(is_extra("Heat (1995)/Heat (1995)-trailer.mkv"));
        assert!(is_extra("Heat (1995)/sample.mkv"));
        assert!(!is_extra("The Interview (2014).mkv"));
        assert!(!is_extra("The Trailer.mkv"));
        let extra = episode("The Wire/Extras/Making of.mkv").unwrap();
        assert_eq!(extra.season(), EXTRAS);
        assert_eq!(extra.code(), None);
        assert_eq!(season_name(1), "Season 01");
        assert_eq!(season_name(0), SPECIALS);
        assert_eq!(
            episode("The Daily Show/The Daily Show 2024-05-06.mkv")
                .unwrap()
                .season(),
            "Season 2024"
        );
    }

    #[test]
    fn names_written_by_organize_read_the_same() {
        let first = movie("x/Blade.Runner.1982.Directors.Cut.2160p.BluRay.mkv").unwrap();
        let again =
            movie("Blade Runner (1982)/Blade Runner (1982) - Director's Cut - 2160p BluRay.mkv")
                .unwrap();
        assert_eq!(
            (first.place(), first.cut, first.quality),
            (again.place(), again.cut, again.quality)
        );
        let first = episode("The.Wire.S01E02.The.Detail.1080p.WEB-DL.mkv").unwrap();
        let again =
            episode("The Wire/Season 01/The Wire - S01E02 - The Detail - 1080p WEB.mkv").unwrap();
        assert_eq!(first.number, again.number);
        assert_eq!(first.title, again.title);
        assert_eq!(first.quality, again.quality);
        assert_eq!(first.show(), again.show());
    }

    #[test]
    fn companions_and_pictures() {
        assert_eq!(companion_suffix("Heat", "Heat.en.srt"), Some(".en.srt"));
        assert_eq!(
            companion_suffix("Heat", "heat-poster.jpg"),
            Some("-poster.jpg")
        );
        assert_eq!(companion_suffix("Heat", "Heatwave.srt"), None);
        assert_eq!(companion_suffix("Amé", "Am"), None);

        let list = |dir: &str| -> Vec<String> {
            match dir {
                "" => ["The Wire S01E02-thumb.jpg", "notes.txt"].as_slice(),
                _ => ["poster.jpg", "season01-poster.png", "fanart.jpg"].as_slice(),
            }
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
        };
        assert_eq!(
            pictures("The Wire S01E02.mkv", "Season 1", &list),
            [
                "The Wire S01E02-thumb.jpg",
                "../season01-poster.png",
                "../poster.jpg"
            ]
        );
        // A movie never looks above its own folder.
        assert_eq!(pictures("Heat.mkv", "Heat (1995)", &list), [""; 0]);
    }
}
