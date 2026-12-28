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
pub const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "ass", "ssa", "sub", "idx", "vtt", "sup", "smi"];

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
            (Some(folder), Some(file)) if self.season_folder || agrees(file, folder) => {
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
    // `Battlestar Galactica 2004` is `Battlestar Galactica (2004)`.
    let bare = |name: &str, year: Option<i64>| {
        year.is_some_and(|y| normalize_name(name) == normalize_name(&format!("{a} {y}")))
    };
    if bare(&b, year_a) {
        return true;
    }
    let bare = |name: &str, year: Option<i64>| {
        year.is_some_and(|y| normalize_name(name) == normalize_name(&format!("{b} {y}")))
    };
    if bare(&a, year_b) {
        return true;
    }
    normalize_name(&a) == normalize_name(&b)
        && (year_a == year_b || year_a.is_none() || year_b.is_none())
}

/// The words of a show's name that tell it from others.
fn words(name: &str) -> Vec<String> {
    normalize_name(name)
        .split_whitespace()
        .filter(|w| !["the", "a", "of", "and", "tv"].contains(w))
        .map(str::to_owned)
        .collect()
}

/// Whether `short` is the first letters of words of `name` in a row (`ms` in "Mobile
/// Suit Gundam", `ttol` in "The Trials of Life").
fn initials_in(short: &str, name: &str) -> bool {
    // Not from the normalized name, which has no "The" in front.
    let initials: String = split_place(name)
        .0
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter_map(|w| w.chars().next())
        .flat_map(char::to_lowercase)
        .collect();
    short.chars().count() >= 2 && short.chars().all(char::is_alphabetic) && initials.contains(short)
}

/// Whether the show a file name gives (`Avatar`, `MS ZETA Gundam`) is the one its folder
/// names in full (`Avatar the last Airbender`, `Mobile Suit ZETA Gundam`): all its words
/// are in the folder's name. A word more (`Stargate Atlantis` under `Stargate`) is
/// another show.
pub(crate) fn agrees(file: &str, folder: &str) -> bool {
    if same_show(file, folder) {
        return true;
    }
    let ((name, _), (place, year)) = (split_place(file), split_place(folder));
    let squash = |s: &str| normalize_name(s).replace(' ', "");
    if squash(&name) == squash(&place) {
        return true;
    }
    let known = words(&place);
    let fits = |name: &str| {
        let own = words(name);
        !own.is_empty()
            && own.iter().all(|w| {
                known.contains(w)
                    || initials_in(w, &place)
                    // Gundam's year 0079 is the show from 1979.
                    || year.is_some_and(|y| {
                        w.len() == 4 && w.starts_with("00") && w[2..] == format!("{:02}", y % 100)
                    })
            })
    };
    // `grp-the.show.s01e01`: a release group in front.
    fits(&name)
        || name
            .split_once('-')
            .is_some_and(|(group, rest)| !group.contains(' ') && fits(rest))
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

/// Whether `path` is a subtitle, by its extension.
pub(crate) fn is_subtitle(path: &str) -> bool {
    SUBTITLE_EXTENSIONS.contains(&extension(split_path(path).1).as_str())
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
                || (matches!(*suffix, "sample" | "trailer") && rest.ends_with(['.', '_']))
                || (*suffix == "sample" && rest.ends_with(' '))
        })
    })
}

/// Whether the folder `name` of a show holds extras: `Extras`, `S1 Extras`, `The Office -
/// Extras`, `OP and ED`.
fn is_extras_folder(name: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let name = normalize_name(name);
    EXTRA_DIRS.contains(&name.as_str())
        || regex(
            &RE,
            r"^(?:documentary|ops?(?: and)? eds?|.*\b(?:screenshots|screens)\b.*|.+ (?:extras|scenes|featurettes|special features|movies|ovas?))$",
        )
        .is_match(&name)
}

/// Whether the name of a file without an episode number says it is an extra of its show.
fn names_extra(text: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(
        &RE,
        r"(?ix)\b(?:
            extras? | ova | nc(?:op|ed)\d* | movie\s\d | bloopers? | out-?takes? | gag\sreel | documentary
          | behind\sthe\sscenes | making\sof | deleted\sscenes? | interviews? | photo\sgallery | slideshow
          | special | video\sdiary | s\d+m\d+
        )\b",
    )
    .is_match(text)
}

/// Whether the video at `path` in a library of shows is an extra.
pub(crate) fn is_show_extra(path: &str) -> bool {
    is_extra(path) || episode(path).is_some_and(|e| e.number == Number::Extra)
}

/// Folders between a show and its videos that say nothing.
const PLAIN_DIRS: &[&str] = &["cover", "covers", "artwork", "episodes"];

/// The number in the name of a folder for one episode (`Episode 01 - Currahee`, `EP05`,
/// `Part 2`).
pub(crate) fn episode_folder(name: &str) -> Option<u32> {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(
        &RE,
        r"(?i)^(?:episode|folge|ep|e|part)[\s.]{0,2}(\d{1,3})(?:$|[\s.\-])",
    )
    .captures(name.trim())
    .and_then(|c| c[1].parse().ok())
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

pub(crate) fn is_junk(name: &str) -> bool {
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
    static NUMBER: OnceLock<Regex> = OnceLock::new();
    let numbered = regex(&NUMBER, r"(?i)^\s*\[(?:s\d+\s?e\d+|\d+x\d+)");
    let text = if numbered.is_match(&text) {
        text
    } else {
        regex(&GROUP, r"^\s*\[[^\]]*\]\s*(\S)")
            .replace(&text, "$1")
            .into_owned()
            .into()
    };
    let masked = masked_word(&text);
    let mut out: String = text
        .split(' ')
        .map(|word| match masked {
            Some(m) if m == word => word.to_owned(),
            _ => word.replace('_', " "),
        })
        .collect::<Vec<_>>()
        .join(" ");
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
    // As Organize writes it ([`Quality::label`]): ` - DVD`, ` - 720p TV`. Elsewhere those
    // words alone say too little.
    static LABEL: OnceLock<Regex> = OnceLock::new();
    let label = regex(
        &LABEL,
        r"\s-\s((?:\d{3,4}p )?(?:HDR )?(BluRay|WEB|DVD|TV))(?: - cd\d+)?$",
    );
    if let Some(c) = label.captures(stem(name)) {
        return Quality {
            source: Some(c[2].to_owned()),
            ..quality_of(&c[1])
        };
    }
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
/// Several seasons (`Season 1-7`, `Series 1 + 2`) are the show's folder, not a season's.
fn season_folder(name: &str) -> Option<(Option<String>, u32)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let text = spaced(name);
    let re = regex(
        &RE,
        r"(?i)^(.*?)[\s\-(\[]*\b(?:(?:season|series|staffel|saison|temporada|stagione|seizoen)\s*(\d{1,4})|s(\d{1,2}))\b",
    );
    static SPECIAL: OnceLock<Regex> = OnceLock::new();
    if regex(&SPECIAL, r"(?i)^specials?\s*(?:[(\[].*)?$").is_match(&text) {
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
    static MORE: OnceLock<Regex> = OnceLock::new();
    let more = regex(
        &MORE,
        r"(?i)^(?:\s*(?:[,&+\-–]|and|to|und|bis)\s*(?:s|season\s*)?\d{1,2}\b|(?:\s\d{1,2}\b){2})",
    );
    if more.is_match(&text[c.get(0)?.end()..]) {
        return None;
    }
    let season = c.get(2).or_else(|| c.get(3))?.as_str().parse().ok()?;
    Some((show_name(&c[1], name), season))
}

/// A show's name as found before a number or as a folder: with its year in brackets
/// (`Battlestar Galactica (2004)`), without technical words. `whole` is the name `text`
/// is from. `None`: nothing left.
fn show_name(text: &str, whole: &str) -> Option<String> {
    let text = spaced(text);
    let end = technical().find(&text).map_or(text.len(), |m| m.start());
    let text = &text[..end];
    // Only release names have a bare year behind the title: "Sealab 2021" is a name.
    let release = !whole.trim().contains(' ') && whole.contains(['.', '_'])
        || technical().is_match(&spaced(whole));
    static YEAR: OnceLock<Regex> = OnceLock::new();
    let re = regex(
        &YEAR,
        r"^(.+?)[\s\-]*[(\[]((?:19|20)\d\d)(?:\s?[-–][^)\]]*)?[)\]]",
    );
    let (name, year) = match re.captures(text) {
        Some(c) => (c[1].to_owned(), c[2].parse().ok()),
        // A year at the end of a release name: `Battlestar.Galactica.2004.S01E01`.
        None => {
            let kept = without_packaging(text);
            match year_in(&kept).filter(|_| release) {
                Some((at, end, year)) if kept[end..].trim().is_empty() => {
                    (kept[..at].to_owned(), Some(year))
                }
                _ => (kept, None),
            }
        }
    };
    let name = trim_title(&without_packaging(&name));
    (!normalize_name(&name).is_empty()).then(|| place_name(&name, year))
}

/// A show's name without what a release says about the package: `The Complete Series`,
/// `(Seasons 1-6 + Commentary)`, `1-26 English Dub`, `[TV-1]`.
fn without_packaging(name: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = regex(
        &RE,
        r"(?ix)[\s\-(\[]+(?:
            (?:the\s)?complete(?:\s(?:tv\s|animated\s|mini-?)?(?:series|seasons?|collection|box-?set|dual)\b.*)?$
          | (?:the\s)?(?:\d+\spart\s)?mini[\s\-]?series$
          | box-?set$ | dual\saudio.*$ | hd\sremaster(?:ed)?\b.*$ | bd$
          | (?:seasons?|series|staffeln?)\s\d.*$ | s\d\d\s?-\s?s?\d\d\b.*$
          | \d{1,3}\s?-\s?\d{1,3}(?:\s\w+)?(?:\s(?:dub|sub)(?:bed)?)?$
          | (?:dvdrip|xvid)\b.*$
          | \[[^\]]*\]?$ | \[[^\]]*\]\s.*$
        )",
    );
    let mut name = name.trim().to_owned();
    // The first cut may uncover another: `X - The Complete Season 1, 2 & 3`.
    while let Some(m) = re.find(&name).filter(|m| m.start() > 0) {
        name.truncate(m.start());
    }
    name
}

/// `S01E02`, `S01E02E03`, `S01E02-E03`, `S01E02-03`.
fn sxe() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(
        &RE,
        r"(?i)\bs(\d{1,4})[\s.\-]*e[p.]?\s?(\d{1,4})(?:(?:\s?-?\s?e(\d{1,4}))+|-(\d{1,3}))?\b",
    )
}

/// `1x02`, `1x02-03`.
fn nxn() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(
        &RE,
        r"(?i)\b(\d{1,2})x(\d{2,3})(?:\s?-\s?(?:\d{1,2}x)?(\d{2,3}))?\b",
    )
}

/// `Season 1 Episode 2`.
fn season_episode() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(
        &RE,
        r"(?i)\b(?:season|staffel|saison)\s*(\d{1,3})[\s,\-]*(?:episode|folge|épisode)\s*(\d{1,4})\b",
    )
}

/// Whether the file at `path` spells out its season and episode (`S01E02`, `1x02`),
/// so that two files saying the same are versions of one episode.
pub(crate) fn spells_number(path: &str) -> bool {
    let text = spaced(stem(split_path(path).1));
    [sxe(), nxn(), season_episode()]
        .iter()
        .any(|re| re.is_match(&text))
}

/// An episode's title without the tags a release left at its end: `[Moonsong]`, `SD DVD`,
/// `(1920x1080)`, `HC E-Subs`.
fn episode_name(text: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = regex(
        &RE,
        r"(?x)(?:^|\s*)(?:
            \[[^\]]*\] | \{[^}]*\} | \(\d{3,4}\s?x\s?\d{3,4}\) | \([A-Z]{2,5}-[A-Z]{2,5}\)
          | (?i:\((?:eng(?:lish)?|ger(?:man)?)\s?(?:dub|sub)(?:bed)?\)) | \(BD
          | (?:^|\s)(?i:SD\s(?:DVD|TV)) | (?:DVDRip|HDTV|BluRay|WEBRip|WEB-DL)
          | (?:^|\s)(?:HC\s)?(?:E|ENG|English)[\s\-]?S(?:UBS|ubs)
          | (?:^|\s-\s)(?:TV|DVD|WEB) | (?:^|\s)(?:WS|TSV)
        )\s*$",
    );
    let clean = |t: &str| {
        t.trim_matches(|c: char| {
            c.is_whitespace() || "-–—_,:([{])}".contains(c) && !")]".contains(c)
        })
        .trim_start_matches(|c: char| c.is_whitespace() || "])-–—_.,:".contains(c))
        .to_owned()
    };
    let mut text = clean(text);
    while let Some(m) = re.find(&text) {
        text = clean(&text[..m.start()]);
    }
    let title = trim_title(&text);
    (!normalize_name(&title).is_empty()).then_some(title)
}

/// An extra's title: its file name without technical words, release tags and the name of
/// its show in front (`Justified Season 03 Extra - Interview TSV` → `Season 03 Extra -
/// Interview`).
fn extra_name(text: &str, show: Option<&str>) -> String {
    let stop = technical().find(text).map_or(text.len(), |m| m.start());
    let mut whole = episode_name(&text[..stop]).unwrap_or_else(|| trim_title(text));
    // `Ending (ED - 720p)`.
    if whole.matches('(').count() > whole.matches(')').count() {
        whole.push(')');
    }
    let Some(show) = show else {
        return whole;
    };
    // `The Office` under `The Office (UK)`.
    let place = split_place(show).0;
    let bare = place.split(" (").next().unwrap_or(&place);
    let rest = whole
        .match_indices(' ')
        .map(|(at, _)| (&whole[..at], &whole[at..]))
        .rfind(|(name, _)| same_show(name, show) || same_show(name, bare))
        .map(|(_, rest)| rest.trim_start());
    let Some(rest) = rest else {
        return whole;
    };
    let title = trim_title(rest);
    // Without a dash between them the name may go on: `Overlord 2 - Interview`, `Misfits
    // in Conversation`.
    let joined = rest.starts_with(|c: char| c.is_ascii_digit() || c.is_lowercase() || c == '&');
    if joined || normalize_name(&title).is_empty() {
        whole
    } else {
        title
    }
}

/// `301` in season 3 is episode 1.
fn in_season(number: u32, season: Option<u32>) -> u32 {
    match season {
        Some(s) if number > 100 && number / 100 == s && !number.is_multiple_of(100) => number % 100,
        _ => number,
    }
}

/// `IV` → 4.
fn roman(text: &str) -> Option<u32> {
    const NUMBERS: &[&str] = &[
        "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X", "XI", "XII", "XIII", "XIV",
        "XV", "XVI", "XVII", "XVIII", "XIX", "XX",
    ];
    let at = NUMBERS.iter().position(|n| n.eq_ignore_ascii_case(text))?;
    u32::try_from(at + 1).ok()
}

/// A double episode whose second number stands in its title: `Wake Up E02 Escape From the
/// Citadel` (1 before it), `& S01E02 - Rising`, `The Guru & 220 The Crossroads` (`raw`
/// 219). The second number, and the title without it.
fn second_number(title: &str, first: u32, raw: u32) -> Option<(u32, String)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = regex(
        &RE,
        r"(?i)(^|\s)(?:(?:&|\+|and)\s?(?:s\d{1,2})?\s?e?(\d{1,3})|e(\d{2,3}))(?:$|[\s\-]+)",
    );
    let c = re.captures(title)?;
    let explicit = c.get(3).is_some() || c[0].to_lowercase().contains('e');
    let n: u32 = c.get(2).or_else(|| c.get(3))?.as_str().parse().ok()?;
    if !(n == raw + 1 && (explicit || raw > 100)) {
        return None;
    }
    let all = c.get(0)?;
    let parts = [&title[..all.start()], &title[all.end()..]]
        .iter()
        .filter_map(|t| episode_name(t))
        .collect::<Vec<_>>();
    Some((first + 1, parts.join(" & ")))
}

/// What a file name says about an episode: show, number, title, whether it was guessed.
type Numbered = (Option<String>, Number, Option<String>, bool);

/// `folder_show` is the show by the folders around the file; numbers that need it to be
/// told from the show's name or its title are only read with one.
fn numbered(name: &str, season: Option<u32>, folder_show: Option<&str>) -> Option<Numbered> {
    static DATE: OnceLock<Regex> = OnceLock::new();
    static EP: OnceLock<Regex> = OnceLock::new();
    static LEAD: OnceLock<Regex> = OnceLock::new();
    static DOTTED: OnceLock<Regex> = OnceLock::new();
    static TRAIL: OnceLock<Regex> = OnceLock::new();
    let text = spaced(name);
    let number = |c: &regex::Captures<'_>, i: usize| -> Option<u32> {
        c.get(i).and_then(|m| m.as_str().parse().ok())
    };
    let after = |end: usize| -> Option<String> {
        let rest = &text[end..];
        let stop = technical().find(rest).map_or(rest.len(), |m| m.start());
        episode_name(&rest[..stop])
    };
    // `hundreds`: the season `301` may be in; not where the number is spelled out.
    let build = |start: usize,
                 end: usize,
                 season: u32,
                 raw: u32,
                 last: Option<u32>,
                 hundreds: Option<u32>| {
        let first = in_season(raw, hundreds);
        let mut last = last
            .map(|l| in_season(l, hundreds))
            .filter(|&l| l > first && l - first < 50)
            .unwrap_or(first);
        let mut title = after(end);
        if last == first {
            if let Some((n, rest)) = title.as_deref().and_then(|t| second_number(t, first, raw)) {
                last = n;
                title = (!rest.is_empty()).then_some(rest);
            }
        }
        (
            show_name(&text[..start], name),
            Number::Episode {
                season,
                first,
                last,
            },
            title,
        )
    };
    let found = |c: &regex::Captures<'_>, season: u32, first: u32, last: Option<u32>| {
        let all = c.get(0).expect("whole match");
        build(all.start(), all.end(), season, first, last, None)
    };
    // Whether what stands before a number is the show, by its folder.
    let is_show = |before: &str| {
        let before = trim_title(before);
        folder_show.is_some_and(|show| agrees(&before, show))
    };

    // Explicit: S01E02, S01E02E03, S01E02-E03, S01E02-03; 1x02; Season 1 Episode 2.
    if let Some(c) = sxe().captures(&text) {
        let last = number(&c, 3).or_else(|| number(&c, 4));
        let (show, n, title) = found(&c, number(&c, 1)?, number(&c, 2)?, last);
        return Some((show, n, title, false));
    }
    for re in [nxn(), season_episode()] {
        if let Some(c) = re.captures(&text) {
            let last = (re.captures_len() > 3).then(|| number(&c, 3)).flatten();
            let (show, n, title) = found(&c, number(&c, 1)?, number(&c, 2)?, last);
            return Some((show, n, title, false));
        }
    }
    // `S01E04Loves.Labours`: the title right behind the number.
    static GLUED: OnceLock<Regex> = OnceLock::new();
    let glued = regex(&GLUED, r"\b[Ss](\d{1,2})[Ee](\d{2})[A-Z][a-z]");
    if let Some(c) = glued.captures(&text) {
        let (start, end) = (c.get(0)?.start(), c.get(2)?.end());
        let (show, n, title) = build(start, end, number(&c, 1)?, number(&c, 2)?, None, None);
        return Some((show, n, title, false));
    }
    // A daily show.
    let date = regex(
        &DATE,
        r"\b((?:19|20)\d\d)[\s.\-](0[1-9]|1[0-2])[\s.\-](0[1-9]|[12]\d|3[01])\b",
    );
    if let Some(c) = date.captures(&text) {
        let all = c.get(0).expect("whole match");
        return Some((
            show_name(&text[..all.start()], name),
            Number::Date(format!("{}-{}-{}", &c[1], &c[2], &c[3])),
            after(all.end()),
            false,
        ));
    }
    // `Episode 5`, `Ep05`, `E05`: the season from the folder, else the first.
    let ep = regex(
        &EP,
        r"(?i)\b(?:episode|folge|session|ep|e)[\s.]{0,2}(\d{1,4})\b",
    );
    if let Some(c) = ep.captures(&text) {
        let (show, n, title) = found(&c, season.unwrap_or(1), number(&c, 1)?, None);
        return Some((show, n, title, season.is_none()));
    }
    // In a season folder, its number and the episode's: `02.01 - The Eyes`.
    static DOTTED_NAME: OnceLock<Regex> = OnceLock::new();
    if regex(&DOTTED_NAME, r"^\s*\d{1,2}\.\d{2,3}(?:$|\D)").is_match(name) {
        let dotted = regex(&DOTTED, r"^(\d{1,2})[.\s](\d{2,3})(?:$|[\s.\-]+)");
        if let (Some(season), Some(c)) = (season, dotted.captures(&text)) {
            if number(&c, 1) == Some(season) {
                let (_, n, title) = found(&c, season, number(&c, 2)?, None);
                return Some((None, n, title, false));
            }
        }
    }
    if let Some(show) = folder_show {
        // `The Office - 1.1 - Downsize`, `00.01 - Pilot`: season and episode.
        static POINT: OnceLock<Regex> = OnceLock::new();
        let point = regex(&POINT, r"^(?:(.+?)\s-\s)?(\d{1,2})\.(\d{1,2})\s-\s");
        if let Some(c) = point.captures(&text) {
            let before = c.get(1).map(|m| m.as_str());
            if before.map_or(c[2].len() == 2 && c[3].len() == 2, is_show) {
                let (_, n, title) = found(&c, number(&c, 2)?, number(&c, 3)?, None);
                return Some((before.map(str::to_owned), n, title, before.is_none()));
            }
        }
        // `Part 3`, `Cosmos, Part IV`, for a show in parts.
        static PART: OnceLock<Regex> = OnceLock::new();
        let part = regex(&PART, r"(?i)\bpart\s(\d{1,2}|[ivx]{1,5})\b");
        if let Some(c) = part.captures(&text) {
            let before = &text[..c.get(0)?.start()];
            let n = c[1].parse().ok().or_else(|| roman(&c[1]));
            if let Some(n) = n.filter(|_| trim_title(before).is_empty() || is_show(before)) {
                let (_, n, title) = found(&c, season.unwrap_or(1), n, None);
                return Some((None, n, title, season.is_none()));
            }
        }
        // `Escaflowne 05`, `Avatar 310 - 311 The Day of Black Sun`, `Universe 01 of 10`: a
        // number right behind the show's name, the longest one that is still its name. A
        // movie of the show (`Ghost in the Shell 2 Innocence 2004`) has a year.
        static BEHIND: OnceLock<Regex> = OnceLock::new();
        let behind = regex(&BEHIND, r"[\s\-,]+(\d{1,3})(?:$|[\s.\-(\[])");
        let mut at = 0;
        let mut best = None;
        while let Some(c) = behind.captures_at(&text, at) {
            let m = c.get(1)?;
            if is_show(&text[..c.get(0)?.start()]) {
                best = Some((c.get(0)?.start(), m.start()));
            }
            at = m.end();
        }
        if let Some((start, from)) = best.filter(|_| season.is_some() || year_in(&text).is_none()) {
            static RANGE: OnceLock<Regex> = OnceLock::new();
            let range = regex(
                &RANGE,
                r"^(\d{1,3})(?:\s?[-&]\s?(\d{1,3})\b)?(?:\sof\s\d{1,3}\b)?",
            );
            let c = range.captures(&text[from..])?;
            let raw = number(&c, 1)?;
            let follows =
                |l: u32| (raw + 1..raw + 4).contains(&l) || raw > 100 && l == raw % 100 + 1;
            let last = number(&c, 2).filter(|&l| follows(l));
            let end = from
                + if last.is_some() || c.get(2).is_none() {
                    c.get(0)?.end()
                } else {
                    c.get(1)?.end()
                };
            let (_, n, title) = build(start, end, season.unwrap_or(1), raw, last, season);
            return Some((None, n, title, season.is_none()));
        }
        // `grp-loee01`: "Life on Earth", episode 1.
        static SHORT: OnceLock<Regex> = OnceLock::new();
        let short = regex(&SHORT, r"(?i)^(?:[a-z0-9]+-)?([a-z]{2,8})e(\d{2,3})\b");
        if let Some(c) = short.captures(&text) {
            if initials_in(&c[1].to_lowercase(), show) {
                let (_, n, title) = found(&c, season.unwrap_or(1), number(&c, 2)?, None);
                return Some((None, n, title, season.is_none()));
            }
        }
    }
    // In a season folder, a number in front: `01 - Pilot`, `102 The Target`.
    let lead = regex(&LEAD, r"^(\d{1,3})(?:$|[\s.\-]+)");
    if let (Some(season), Some(c)) = (season, lead.captures(&text)) {
        let (_, n, title) = found(&c, season, in_season(number(&c, 1)?, Some(season)), None);
        return Some((None, n, title, false));
    }
    // `Show - 05`, `Show - 05v2`: numbered through, as anime is.
    let trail = regex(&TRAIL, r"(?i)\s-\s(\d{2,4})(?:v\d)?(?:$|\s)");
    if let Some(c) = trail.captures(&text) {
        let (show, n, title) = found(
            &c,
            season.unwrap_or(1),
            in_season(number(&c, 1)?, season),
            None,
        );
        return Some((show, n, title, season.is_none()));
    }
    None
}

/// The episode at `path`. `None`: nothing says which show or episode it is.
pub fn episode(path: &str) -> Option<Episode> {
    let (dir, name) = split_path(path);
    let extra = is_extra(path);
    // Folders from the file outwards: extras folders, the season, then the show. Folders
    // inside one for extras or for a single episode name neither.
    let mut extra = extra;
    let mut season = None;
    let mut season_seen = false;
    let mut folder_show = None;
    let mut from_folder: Option<Numbered> = None;
    let mut folders: Vec<&str> = dir.split('/').filter(|c| !c.is_empty()).collect();
    // A folder right in the library is the show's, whatever it is called.
    if let Some(at) = (1..folders.len()).find(|&i| is_extras_folder(folders[i])) {
        extra = true;
        folders.truncate(at);
    } else if let Some(at) = (1..folders.len()).find(|&i| episode_folder(folders[i]).is_some()) {
        folders.truncate(at);
    }
    while let Some(folder) = folders.pop() {
        if is_extras_folder(folder) && EXTRA_DIRS.contains(&normalize_name(folder).as_str())
            || PLAIN_DIRS.contains(&normalize_name(folder).as_str())
        {
            continue;
        }
        // The folder of one episode (`The.Wire.S01E02.1080p-GRP/`).
        if let Some(found) = numbered(folder, None, None).filter(|f| !f.3) {
            folder_show = folder_show.or_else(|| found.0.clone());
            from_folder = from_folder.or(Some(found));
            continue;
        }
        let above = folders
            .last()
            .filter(|f| !is_junk(f))
            .and_then(|f| show_name(f, f));
        let numbered_like_above = || {
            // `Through the Wormhole 2/` in `Through the Wormhole/`.
            static RE: OnceLock<Regex> = OnceLock::new();
            let text = spaced(folder);
            let c = regex(&RE, r"^(.+?)\s(\d{1,2})\s*(?:[(\[].*)?$").captures(&text)?;
            let above = above.as_deref()?;
            same_show(&c[1], above).then(|| Some((None, c[2].parse().ok()?)))?
        };
        if let Some((show, number)) = season_folder(folder).or_else(numbered_like_above) {
            // The specials of a season (`Season 4/Specials/`) keep their own.
            season = season.or(Some(number));
            season_seen = true;
            if show.is_some() {
                // One name for all seasons: that of the folder around them.
                folder_show = match (show, above) {
                    (Some(show), Some(above)) if same_show(&show, &above) => Some(above),
                    (show, _) => show,
                };
                break;
            }
            continue;
        }
        if folder_show.is_none() && !is_junk(folder) {
            folder_show = show_name(folder, folder);
        }
        break;
    }
    // `Californication [2x01].avi.avi`.
    let own_name = Some(stem(name))
        .filter(|s| is_video(s))
        .map_or(stem(name), stem);
    let own = if extra {
        None
    } else {
        numbered(own_name, season, folder_show.as_deref())
    };
    if own.is_none() && from_folder.is_none() && folder_show.is_some() {
        extra |= season == Some(0) || names_extra(&spaced(own_name));
    }
    let (file_show, number, title, guessed) = match (own, from_folder) {
        _ if extra => (
            None,
            Number::Extra,
            Some(extra_name(&spaced(own_name), folder_show.as_deref())),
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
        if season_folder(name).is_none() && !is_extras_folder(name) {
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
    // `Show.S01E01_.mp4`, `Show.S01E01_eng.srt`.
    let stem = stem.trim_end_matches(['_', '-', '.', ' ']);
    if stem.is_empty() {
        return None;
    }
    let rest = name
        .get(..stem.len())
        .and_then(|head| head.eq_ignore_ascii_case(stem).then(|| &name[stem.len()..]))?;
    rest.chars()
        .next()
        .is_none_or(|c| !c.is_alphanumeric())
        .then_some(rest)
}

/// Whether `file` belongs to the episode `video` alone, and not to its whole season or
/// show: it, or a folder it is in, is named after the video or has its number, or it is
/// in the episode's own folder.
pub(crate) fn belongs_to_episode(video: &str, file: &str) -> bool {
    let (dir, name) = split_path(video);
    let file = crate::folders::inner(file);
    let own = dir
        .split('/')
        .enumerate()
        .filter(|(i, f)| {
            (*i > 0 && episode_folder(f).is_some()) || numbered(f, None, None).is_some_and(|n| !n.3)
        })
        .map(|(i, _)| dir.split('/').take(i + 1).collect::<Vec<_>>().join("/"))
        .next();
    if own.is_some_and(|own| file.strip_prefix(&own).is_some_and(|r| r.starts_with('/'))) {
        return true;
    }
    let below = match dir {
        "" => Some(file),
        dir => file.strip_prefix(dir).and_then(|r| r.strip_prefix('/')),
    };
    let named = below.is_some_and(|below| {
        below
            .split('/')
            .any(|part| companion_suffix(stem(name), part).is_some())
    });
    named || {
        let number = companion_number(dir, split_path(file).1);
        number.is_some() && number == episode(video).map(|e| e.number)
    }
}

/// The episode a file is for by its name alone, read as if it lay beside the videos in
/// `dir`: `Subtitles/English/Cosmos, Part 1.srt`.
pub(crate) fn companion_number(dir: &str, name: &str) -> Option<Number> {
    let path = format!("{dir}/{}.mkv", stem(name));
    episode(&path)
        .map(|e| e.number)
        .filter(|n| *n != Number::Extra)
}

/// The season a path's folders name, to tell the extras of two seasons apart.
pub(crate) fn season_hint(path: &str) -> Option<String> {
    let (dir, _) = split_path(path);
    dir.split('/')
        .rev()
        .find_map(season_folder)
        .map(|(_, season)| season_name(season))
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
    let season = numbered(&stem, None, None)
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

/// The one word whose `_` stands for a letter: `Kevin Can F_ck Himself` (a `*` can't be in
/// a file name). Elsewhere an underscore is a space.
fn masked_word(text: &str) -> Option<&str> {
    if !text.trim().contains(' ') {
        return None;
    }
    let mut with = text.split(' ').filter(|word| word.contains('_'));
    let word = with.next().filter(|_| with.next().is_none())?;
    let (before, after) = word.split_once('_')?;
    let short =
        (1..=2).contains(&before.chars().count()) && (1..=3).contains(&after.chars().count());
    (short && before.chars().all(char::is_alphabetic) && after.chars().all(char::is_lowercase))
        .then_some(word)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(path: &str) -> (String, Option<i64>) {
        let m = movie(path).unwrap_or_else(|| panic!("{path}: nothing found"));
        (m.title, m.year)
    }

    #[test]
    fn an_underscore_can_mask_a_letter() {
        assert_eq!(masked_word("Kevin Can F_ck Himself"), Some("F_ck"));
        assert_eq!(masked_word("Bull Sh_t"), Some("Sh_t"));
        for text in [
            "Es_war_einmal",
            "Gundam ZZ_OP",
            "A_B C_d",
            "Lost_and found",
            "Part 1_2",
        ] {
            assert_eq!(masked_word(text), None, "{text}");
        }
        let e =
            episode("Kevin Can F_ck Himself/Season 2/Kevin.Can.Fuck.Himself.S02E01.mkv").unwrap();
        assert_eq!(e.folder_show.as_deref(), Some("Kevin Can F_ck Himself"));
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

    /// Every way of numbering found in a real library.
    #[test]
    fn episodes_numbered_in_other_ways() {
        for (path, show, code, title) in [
            ("Mobile Suit Gundam ZZ (1986-87)/MS Gundam ZZ - Ep. 01 - Prelude ZZ (720p).mkv", "Mobile Suit Gundam ZZ (1986)", "S01E01", "Prelude ZZ"),
            ("Dragonball GT/Dragonball GT 44 - 17 Times 2.mkv", "Dragonball GT", "S01E44", "17 Times 2"),
            ("Dragon Ball Super/Dragon Ball Super - Season 4/Dragon Ball Super 47.mp4", "Dragon Ball Super", "S04E47", ""),
            ("Dragonball/Dragonball - S01E101 - The Fallen.mkv", "Dragonball", "S01E101", "The Fallen"),
            ("Avatar the last Airbender/Season 2/Avatar - The Last Airbender - 201 - The Avatar State.avi", "Avatar the last Airbender", "S02E01", "The Avatar State"),
            ("Avatar the last Airbender/Season 3/Avatar 301 The Awakening.avi", "Avatar the last Airbender", "S03E01", "The Awakening"),
            ("Avatar the last Airbender/Season 3/Avatar 310 - 311 The Day of Black Sun [Moonsong].avi", "Avatar the last Airbender", "S03E10-E11", "The Day of Black Sun"),
            ("Avatar the last Airbender/Season 1/Avatar - The Last Airbender 101-02 The Avatar Returns.avi", "Avatar the last Airbender", "S01E01-E02", "The Avatar Returns"),
            ("The Office (UK)/The Office - 1.1 - Downsize .avi", "The Office (UK)", "S01E01", "Downsize"),
            ("Golden Boy/[S01E01] Computer Lesson.mkv", "Golden Boy", "S01E01", "Computer Lesson"),
            ("Carl Sagan's Cosmos/Part 1 - The Shores of the Cosmic Ocean.avi", "Carl Sagan's Cosmos", "S01E01", "The Shores of the Cosmic Ocean"),
            ("Roots (2016)/Season 1/Roots (2016) - Part 1.mkv", "Roots (2016)", "S01E01", ""),
            ("Cowboy Bebop/[CBM]_Cowboy_Bebop_-_Session_01_-_Asteroid_Blues_[720p]_[ACFADD3A].mkv", "Cowboy Bebop", "S01E01", "Asteroid Blues"),
            ("The Day The Universe Changed (1985)/The Day The Universe Changed 01 of 10 The Way We Are.avi", "The Day The Universe Changed (1985)", "S01E01", "The Way We Are"),
            ("Life.On.Earth.1979.720p.BluRay.x264-GRP/grp-loee01.720p.mkv", "Life On Earth (1979)", "S01E01", ""),
            ("Futurama/Futurama.S01E04Loves.Labours.Lost.DVDRip.mkv", "Futurama", "S01E04", "Loves Labours Lost"),
            ("Adventure Time/00.01 - Pilot.mp4", "Adventure Time", "S00E01", "Pilot"),
            ("Adventure Time/Adventure.Time.S06E01.Wake.Up.E02.Escape.From.The.Citadel.HDTV.x264-GRP.mp4", "Adventure Time", "S06E01-E02", "Wake Up & Escape From The Citadel"),
            ("Stargate/Stargate Atlantis/Stargate Atlantis S01E01 & S01E02 - Rising .avi", "Stargate Atlantis", "S01E01-E02", "Rising"),
            // Names of shows.
            ("Sealab 2021/Season 1/Sealab 2021 - S01E02 - Radio Free Sealab.mp4", "Sealab 2021", "S01E02", "Radio Free Sealab"),
            ("Barry/Barry (2018) Season 3 S03 (1080p)/Barry (2018) - S03E01 - forgiving jeff.mkv", "Barry", "S03E01", "forgiving jeff"),
            ("The Venture Bros. (Seasons 1-6 +Commentary) [480p]/Season 1/The Venture Bros - S01E01 - Dia de los Dangerous.mkv", "The Venture Bros", "S01E01", "Dia de los Dangerous"),
            ("Garth.Marenghi's.Darkplace.DVDrip.XviD/EP01 - Once Upon A Beginning/EP01 - Once Upon A Beginning.avi", "Garth Marenghi's Darkplace", "S01E01", "Once Upon A Beginning"),
            ("The Trials of Life/ttol_e01_Arriving.avi", "The Trials of Life", "S01E01", "Arriving"),
            ("Unsere Muetter, unsere Vaeter/itn-unsere.muetter.unsere.vaeter.s01e01.720p.mkv", "Unsere Muetter, unsere Vaeter", "S01E01", ""),
            // Tags behind the title.
            ("Star Trek Voyager/Star Trek Voyager - 1x03 - Parallax [snake_eyes].avi", "Star Trek Voyager", "S01E03", "Parallax"),
            ("The A-Team/The A-Team - [1x01-1x02] - Mexican Slayride - DvdRip-GRP.avi", "The A-Team", "S01E01-E02", "Mexican Slayride"),
            ("Californication/Californication [2x01].avi.avi", "Californication", "S02E01", ""),
        ] {
            let title = Some(title.to_owned()).filter(|t| !t.is_empty());
            assert_eq!(e(path), (show.to_owned(), code.to_owned(), title), "{path}");
        }
    }

    #[test]
    fn extras_are_their_shows() {
        for (path, show) in [
            (
                "Misfits/Extras/Online Misfits/Online Films - I Spy.avi",
                "Misfits",
            ),
            (
                "Six Feet Under/Cover/Extras/In Memoriam Part 1.avi",
                "Six Feet Under",
            ),
            (
                "Overlord/Overlord - S1/S1 Extras/Overlord - S01S08.mkv",
                "Overlord",
            ),
            (
                "Overlord/Overlord - Movies/Overlord - Movie 1.mkv",
                "Overlord",
            ),
            (
                "Outrageous Fortune/Season 3/Outrageous Fortune Season 3 Extra - Photo Gallery.mkv",
                "Outrageous Fortune",
            ),
        ] {
            let found = episode(path).unwrap();
            assert_eq!(
                (found.show(), &found.number),
                (Some(show), &Number::Extra),
                "{path}"
            );
        }
        let special =
            episode("Ghosts/Season 4/Specials/Ghosts (2019) - S00E12 - Gone.mkv").unwrap();
        assert_eq!(special.show(), Some("Ghosts"));
        // Another show in the folder of the first stays another show.
        assert!(!agrees("Stargate Atlantis", "Stargate"));
        assert!(agrees("MS ZETA Gundam", "Mobile Suit ZETA Gundam (1985)"));
    }

    #[test]
    fn extras_do_not_repeat_their_show() {
        for (file, title) in [
            (
                "Justified/Extras/Justified Season 03 Extra - Walton Goggins Interview TSV.mkv",
                "Season 03 Extra - Walton Goggins Interview",
            ),
            (
                "The Office (UK)/Extras/The Office - Closed For Business.avi",
                "Closed For Business",
            ),
            (
                "Roots (1977)/Extras/Roots (1977) - Crossing Over (720p).mkv",
                "Crossing Over",
            ),
            ("Sealab 2021/Extras/Sealab 2021 - Quinnmas.avi", "Quinnmas"),
            (
                "Overlord/Extras/[Judas] Overlord - S01 NCOP.mkv",
                "S01 NCOP",
            ),
            (
                "Overlord/Extras/Overlord - Ending, 1 of 2 (ED - 720p).mkv",
                "Ending, 1 of 2 (ED)",
            ),
            // The name goes on, or is all there is.
            (
                "Overlord/Extras/Overlord 2 - At Anime Expo.mkv",
                "Overlord 2 - At Anime Expo",
            ),
            (
                "Misfits/Extras/Misfits in Conversation.avi",
                "Misfits in Conversation",
            ),
            ("Misfits/Extras/Misfits.avi", "Misfits"),
            (
                "Misfits/Extras/The Making Of Misfits.avi",
                "The Making Of Misfits",
            ),
            ("Misfits/Extras/1080p.mkv", "1080p"),
        ] {
            assert_eq!(e(file).2.as_deref(), Some(title), "{file}");
        }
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
                "Adventure Time/Season 2/02.01 - It Came from the Nightosphere.mp4",
                "Adventure Time",
                "S02E01",
                Some("It Came from the Nightosphere"),
            ),
            (
                "Adventure Time/Season 2/02.26.Heat.Signature.mp4",
                "Adventure Time",
                "S02E26",
                Some("Heat Signature"),
            ),
            (
                "Dark/Season 1/02 10 Kleine Lügen.mkv",
                "Dark",
                "S01E02",
                Some("10 Kleine Lügen"),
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
        assert!(is_extra("Baise Moi/Baise.Moi.Theatrical.Trailer.mp4"));
        assert!(is_extra("Heat/Heat [1995] 1080p sample.mp4"));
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
        for (name, label) in [
            ("Funny Games (1997) - DVD.avi", "DVD"),
            ("Event Horizon (1997) - 720p TV.mkv", "720p TV"),
            ("Der Knochenmann (2009) - DVD - cd2.avi", "DVD"),
        ] {
            assert_eq!(quality(name).label().as_deref(), Some(label), "{name}");
        }
        let first = episode("The.Wire.S01E02.The.Detail.1080p.WEB-DL.mkv").unwrap();
        let again =
            episode("The Wire/Season 01/The Wire - S01E02 - The Detail - 1080p WEB.mkv").unwrap();
        assert_eq!(first.number, again.number);
        assert_eq!(first.title, again.title);
        assert_eq!(first.quality, again.quality);
        assert_eq!(first.show(), again.show());
        // The source alone is no title.
        for (name, title) in [
            ("Heroes/Season 01/Heroes - S01E09 - TV.avi", None),
            (
                "Futurama/Season 02/Futurama - S02E05 - I Second That Emotion - DVD.mkv",
                Some("I Second That Emotion"),
            ),
        ] {
            let again = episode(name).unwrap();
            assert_eq!(again.title.as_deref(), title, "{name}");
            assert!(again.quality.source.is_some(), "{name}");
        }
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
