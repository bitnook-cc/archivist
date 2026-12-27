//! The built-in TMDB look-up (themoviedb.org): titles, years, genres, cast and posters of
//! movies, and the names of TV episodes.
//!
//! **Query.** The movie or episode as the user placed it, else its `.nfo`, else its name
//! ([`crate::video`]): title and year, or show, season and episode; an IMDb or TMDB
//! number from the `.nfo` instead when there is one. No path or file name is sent.
//!
//! **Choosing.** Only results that are called what the query says count: by their title or
//! original title, that title in another spelling ([`super::titles`]), or another title
//! TMDB lists for them (`Wickie und die starken Männer`; asked about the first
//! [`MAX_CHECKED`] results only when their own titles don't match). Their year is at most
//! one off (release dates differ by country). A movie may have the name of its series in
//! front (`James Bond GoldenEye`) when TMDB's collection says so. Without a year the most popular one is
//! taken, with less confidence. A show found in one of the other ways keeps the name the
//! library has for it, so its episodes stay together with its extras.
//!
//! When TMDB knows none of that, a model may say what the video is ([`SOURCE_HINT`]) and
//! TMDB is asked once more, with that name; the episode's number stays the file's.
//!
//! The key is TMDB's "API key" (sent in the address, so it is redacted from every
//! message) or its "API read access token" (sent as a header).

use super::{
    comics::Client,
    config::Parsed,
    http,
    limit::{RateLimiter, Window},
    secrets, signal, titles, Subject, Tag, TagProvider, TagRequest, TagResponse, Wants,
    SOURCE_HINT,
};
use crate::{
    extract::{SOURCE_NFO, SOURCE_USER},
    ontology::normalize::normalize_name,
    thumbs::MAX_ONLINE_COVER_BYTES,
    video::{self, Number, Shelf, MOVIE, SHOW},
    Error, Result,
};
use serde_json::Value;
use std::{collections::HashMap, sync::Mutex, time::Duration};

/// What the consent text says TMDB receives (review P7): what [`Query`] holds.
pub(crate) const SENDS: &str = "the title and year of a movie, or the show, season and episode number (for videos without a poster of their own, the poster is downloaded from TMDB)";

const PUBLIC_ORIGIN: &str = "https://api.themoviedb.org";
const IMAGES: &str = "https://image.tmdb.org/t/p/w500";
/// Cast members kept (TMDB lists the leads first).
const MAX_CAST: usize = 10;
const MAX_STUDIOS: usize = 3;
/// Results whose other titles are asked for.
const MAX_CHECKED: usize = 5;
/// Words a series name in front of a movie's title may have (`James Bond 007 …`).
const MAX_SERIES_WORDS: usize = 4;
/// Bump when more titles are found: a "don't know" from before is asked again.
const MATCHING: u32 = 2;

/// What is looked up for one video.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Query {
    Movie {
        title: String,
        year: Option<i64>,
        tmdb: Option<String>,
        imdb: Option<String>,
    },
    Episode {
        show: String,
        year: Option<i64>,
        number: Number,
    },
}

/// The show's other name, of the folder's and the file's, to search by when TMDB doesn't
/// know `show` (`Kevin Can F_ck Himself/Kevin.Can.Fuck.Himself…`). A different name
/// (`Warhammer 40K Angels of Death/Angels of Death - 01`) could be another show, so it
/// only counts when the year has to be right too.
fn other_name(req: &TagRequest, show: &str, year: Option<i64>) -> Option<String> {
    if req
        .signals
        .iter()
        .any(|s| s.source == SOURCE_USER && s.key == SHOW)
    {
        return None; // the user's word
    }
    let episode = video::episode(&req.path)?;
    [episode.file_show, episode.folder_show]
        .into_iter()
        .flatten()
        .map(|name| video::split_place(&name).0)
        .find(|name| !titles::same(name, show) && (year.is_some() || titles::alike(name, show)))
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.len() <= 10 && text.chars().all(|c| c.is_ascii_digit())
}

/// The kind of video, unless it is one TMDB doesn't list (a trailer, a subtitle).
fn listed(req: &TagRequest) -> Option<Shelf> {
    if !video::is_video(&req.path) {
        return None;
    }
    let shelf = Shelf::of(req.library.levels.iter().map(String::as_str))?;
    let extra = match shelf {
        Shelf::Movies => video::is_extra(&req.path),
        Shelf::Shows => video::episode(&req.path).is_some_and(|e| e.number == Number::Extra),
    };
    (!extra).then_some(shelf)
}

/// Season and episode as a model says them (`Season 01`, `Specials`).
fn hinted_number(req: &TagRequest) -> Option<Number> {
    let season = signal(req, SOURCE_HINT, video::SEASON)?;
    let season = if season.eq_ignore_ascii_case(video::SPECIALS) {
        0
    } else {
        season.rsplit(' ').next()?.parse().ok()?
    };
    let first = signal(req, SOURCE_HINT, "episode")?.parse().ok()?;
    Some(Number::Episode {
        season,
        first,
        last: first,
    })
}

impl Query {
    /// What a model said the video is, else what its files say.
    fn of(req: &TagRequest) -> Option<Query> {
        let shelf = listed(req)?;
        let plain = Query::plain(req);
        let hint = |key: &str| signal(req, SOURCE_HINT, key);
        match shelf {
            Shelf::Movies => {
                let Some(name) = hint(MOVIE).or(hint("title")) else {
                    return plain;
                };
                let (title, year) = video::split_place(name);
                let own = match plain {
                    Some(Query::Movie { year, .. }) => year,
                    _ => None,
                };
                let said = hint("year").and_then(|y| y.get(..4)?.parse().ok());
                Some(Query::Movie {
                    title,
                    year: year.or(said).or(own),
                    tmdb: None,
                    imdb: None,
                })
            }
            Shelf::Shows => {
                let Some(name) = hint(SHOW) else {
                    return plain;
                };
                let (show, year) = video::split_place(name);
                let number = match plain {
                    Some(Query::Episode { number, .. }) => number,
                    _ => match video::episode(&req.path) {
                        Some(e) => e.number,
                        None => hinted_number(req)?,
                    },
                };
                Some(Query::Episode { show, year, number })
            }
        }
    }

    fn plain(req: &TagRequest) -> Option<Query> {
        let find = |source: &str, key: &str| {
            req.signals
                .iter()
                .find(|s| s.source == source && s.key == key)
                .map(|s| s.value.trim())
                .filter(|v| !v.is_empty())
        };
        // The file is a video, not a stray subtitle.
        if !video::is_video(&req.path) || req.path.is_empty() {
            return None;
        }
        match Shelf::of(req.library.levels.iter().map(String::as_str))? {
            Shelf::Movies => {
                if video::is_extra(&req.path) {
                    return None;
                }
                let nfo = |key| find(SOURCE_NFO, key);
                let ids = |tmdb: Option<&str>, imdb: Option<&str>| {
                    (
                        tmdb.filter(|t| digits(t)).map(str::to_owned),
                        imdb.filter(|i| i.starts_with("tt") && digits(&i[2..]))
                            .map(str::to_owned),
                    )
                };
                let named = video::movie(&req.path);
                let (title, year, (tmdb, imdb)) = if let Some(place) = find(SOURCE_USER, MOVIE) {
                    // The user's word replaces a wrong `.nfo`, its numbers included.
                    let (title, year) = video::split_place(place);
                    (title, year, (None, None))
                } else if let Some(title) = nfo("title") {
                    let year = nfo("year").and_then(|y| y.get(..4)?.parse().ok());
                    (title.to_owned(), year, ids(nfo("tmdb"), nfo("imdb")))
                } else {
                    let m = named?;
                    (m.title, m.year, ids(None, nfo("imdb")))
                };
                Some(Query::Movie {
                    title,
                    year,
                    tmdb,
                    imdb,
                })
            }
            Shelf::Shows => {
                let e = video::episode(&req.path)?;
                if e.number == Number::Extra {
                    return None;
                }
                let show = find(SOURCE_USER, SHOW)
                    .or(find(SOURCE_NFO, "show_title"))
                    .or(e.show())?;
                let (mut show, mut year) = video::split_place(show);
                // The folder's year goes with the `.nfo`'s name.
                if let Some(folder) = e
                    .show()
                    .filter(|f| year.is_none() && video::same_show(f, &show))
                {
                    let (name, folder_year) = video::split_place(folder);
                    if folder_year.is_some() {
                        (show, year) = (name, folder_year);
                    }
                }
                // One the file name has: `Ghosts/Season 1/Ghosts.2019.S01E01.mkv`.
                let file = e
                    .file_show
                    .as_deref()
                    .filter(|f| video::same_show(f, &show));
                year = year.or(file.and_then(|f| video::split_place(f).1));
                Some(Query::Episode {
                    show,
                    year,
                    number: e.number,
                })
            }
        }
    }
}

pub(crate) struct Tmdb {
    id: String,
    version: String,
    base: String,
    images: String,
    /// `api_key=…&`, or nothing when the key goes in a header.
    key: String,
    client: Client,
    image_agent: ureq::Agent,
    /// Answers about shows, asked for once per run and not once per episode.
    memo: Mutex<HashMap<String, Value>>,
}

impl Tmdb {
    /// `key`: the API key saved for the endpoint's own origin.
    pub fn new(id: &str, version: String, parsed: &Parsed, key: Option<String>) -> Result<Tmdb> {
        let endpoint = parsed.endpoint().unwrap_or_default();
        let origin = secrets::origin(&endpoint)?;
        let base = endpoint.trim().trim_end_matches('/').to_owned();
        let key = key
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty())
            .ok_or_else(|| Error::Provider("needs your TMDB API key".into()))?;
        // An access token is a JWT, much longer than an API key's 32 digits.
        let token = key.len() > 64;
        let timeout = Duration::from_secs(parsed.timeout_secs());
        let limiter = if secrets::is_loopback(&origin) {
            RateLimiter::unlimited()
        } else {
            // TMDB allows about 40 requests a second; stay well below.
            RateLimiter::new(
                vec![Window {
                    limit: 100,
                    per: Duration::from_secs(10),
                }],
                Duration::ZERO,
                Duration::from_secs(120),
            )
        };
        let images = if origin == PUBLIC_ORIGIN {
            IMAGES.to_owned()
        } else {
            format!("{base}/images")
        };
        Ok(Tmdb {
            id: id.to_owned(),
            // The built-in code is part of the version: bump it when parsing changes.
            version: format!("tmdb1-{version}"),
            client: Client::new(
                "TMDB",
                http::agent(&origin, timeout),
                token.then(|| format!("Bearer {key}")),
                Some(key.clone()),
                limiter,
            ),
            image_agent: http::agent(&secrets::origin(&images)?, timeout),
            key: if token {
                String::new()
            } else {
                format!("api_key={}&", http::encode(&key))
            },
            base,
            images,
            memo: Mutex::default(),
        })
    }

    /// `GET /3/<path>?…`; `Null` when TMDB has no such thing.
    fn get(&self, path: &str, query: &str) -> Result<Value> {
        let url = format!("{}/3/{path}?{}{query}", self.base, self.key);
        let reply = self.client.get(&url, &[])?;
        if reply.status == 404 {
            return Ok(Value::Null);
        }
        self.client.json(&reply)
    }

    fn get_once(&self, path: &str, query: &str) -> Result<Value> {
        self.once(format!("{path}?{query}"), || self.get(path, query))
    }

    /// What `ask` answers, asked once per run and `key`.
    fn once(&self, key: String, ask: impl FnOnce() -> Result<Value>) -> Result<Value> {
        if let Some(found) = self
            .memo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
        {
            return Ok(found.clone());
        }
        let value = ask()?;
        self.memo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, value.clone());
        Ok(value)
    }

    fn movie(
        &self,
        title: &str,
        year: Option<i64>,
        tmdb: Option<&str>,
        imdb: Option<&str>,
    ) -> Result<TagResponse> {
        let by_number = |id| Found {
            id,
            confidence: 0.95,
            by: Match::Title,
        };
        let found = if let Some(id) = tmdb {
            Some(by_number(id.to_owned()))
        } else if let Some(imdb) = imdb {
            let found = self.get(&format!("find/{imdb}"), "external_source=imdb_id")?;
            text(&found["movie_results"][0]["id"]).map(by_number)
        } else {
            None
        };
        let found = match found {
            Some(found) => Some(found),
            None => self.search(MOVIES, title, year)?,
        };
        let Some(Found { id, confidence, by }) = found else {
            return Ok(TagResponse::default());
        };
        let movie = self.get(
            &format!("movie/{id}"),
            "append_to_response=credits,release_dates",
        )?;
        // A title in the library's language stays what it is.
        let own = (by == Match::OtherTitle).then_some(title);
        Ok(movie_response(&movie, own, confidence))
    }

    /// The movie or show called `title`: by the results' own titles, else by what else
    /// TMDB says about them (other titles, the series a movie belongs to).
    fn search(&self, kind: Catalogue, title: &str, year: Option<i64>) -> Result<Option<Found>> {
        // Of two names, the search takes one at a time.
        let first = titles::both_names(title).map(|(first, _)| first);
        for term in std::iter::once(title).chain(first) {
            // Unfiltered by year: TMDB's may be one off.
            let list = self.results(kind, term)?;
            if let Some(found) = by_title(&list, title, year, kind) {
                return Ok(Some(found));
            }
            if let Some(found) = self.by_details(&list, title, year, kind, |_| true)? {
                return Ok(Some(found));
            }
        }
        if kind.path == MOVIES.path {
            // `James Bond GoldenEye`: search without the words in front, one after the other.
            let words: Vec<&str> = title.split_whitespace().collect();
            for skip in 1..words.len().min(MAX_SERIES_WORDS + 1) {
                let list = self.results(kind, &words[skip..].join(" "))?;
                let likely = |r: &Value| {
                    let name = r[kind.name].as_str().unwrap_or_default();
                    titles::may_have_series(title, name)
                };
                if let Some(found) = self.by_details(&list, title, year, kind, likely)? {
                    return Ok(Some(found));
                }
            }
        }
        Ok(None)
    }

    /// The first of the `likely` results that is `title` by its other titles or with the
    /// name of its series.
    fn by_details(
        &self,
        list: &Value,
        title: &str,
        year: Option<i64>,
        kind: Catalogue,
        likely: impl Fn(&Value) -> bool,
    ) -> Result<Option<Found>> {
        let candidates = list_of(&list["results"])
            .iter()
            .filter(|r| year.is_none_or(|y| years_off(r, y, kind).is_some()))
            .filter(|r| likely(r));
        for result in candidates.take(MAX_CHECKED) {
            let Some(id) = text(&result["id"]) else {
                continue;
            };
            let more = self.more_about(kind, &id)?;
            let names: Vec<&str> = list_of(&more["titles"])
                .iter()
                .chain([&result[kind.name], &result[kind.original]])
                .filter_map(Value::as_str)
                .collect();
            let series = more["series"].as_str();
            let by = if is_called(title, &names) {
                Match::OtherTitle
            } else if series.is_some_and(|s| {
                let own = result[kind.name].as_str();
                own.is_some_and(|own| titles::with_series(title, own, s))
            }) {
                Match::Spelling
            } else {
                continue;
            };
            return Ok(Some(Found {
                id,
                confidence: if year.is_some() { 0.8 } else { 0.7 },
                by,
            }));
        }
        Ok(None)
    }

    fn results(&self, kind: Catalogue, term: &str) -> Result<Value> {
        self.get_once(
            &format!("search/{}", kind.path),
            &format!("query={}&include_adult=false", http::encode(term)),
        )
    }

    /// The other titles of a movie or show and a movie's series, asked for once per run.
    fn more_about(&self, kind: Catalogue, id: &str) -> Result<Value> {
        self.once(format!("more/{}/{id}", kind.path), || {
            let details = self.get(
                &format!("{}/{id}", kind.path),
                "append_to_response=alternative_titles,translations",
            )?;
            Ok(serde_json::json!({
                "titles": other_titles(&details),
                "series": details["belongs_to_collection"]["name"],
            }))
        })
    }

    /// The show called `show`, else the one of that country (`The Office (UK)`).
    fn show(&self, show: &str, year: Option<i64>) -> Result<Option<Found>> {
        if let Some((bare, country)) = titles::with_country(show) {
            let list = self.results(SHOWS, bare)?;
            let found = choose(&list, year, SHOWS, |r| {
                let there = list_of(&r["origin_country"])
                    .iter()
                    .any(|c| c.as_str() == Some(country));
                let called = |k: &str| r[k].as_str().is_some_and(|n| titles::same(n, bare));
                there && (called(SHOWS.name) || called(SHOWS.original))
            });
            if let Some((result, confidence)) = found {
                if let Some(id) = text(&result["id"]) {
                    return Ok(Some(Found {
                        id,
                        confidence,
                        by: Match::OtherTitle,
                    }));
                }
            }
        }
        self.search(SHOWS, show, year)
    }

    /// `other`: another name to search by when `show` isn't found. `own`: the library's
    /// name for the show, when that is not `show`.
    fn episode(
        &self,
        show: &str,
        year: Option<i64>,
        other: Option<&str>,
        own: Option<&str>,
        number: &Number,
    ) -> Result<TagResponse> {
        let mut found = self.show(show, year)?;
        if let (None, Some(other)) = (&found, other) {
            found = self.show(other, year)?.map(|f| Found {
                by: Match::OtherTitle,
                ..f
            });
        }
        let Some(Found { id, confidence, by }) = found else {
            return Ok(TagResponse::default());
        };
        let own = own.or((by != Match::Title).then_some(show));
        let details = self.get_once(
            &format!("tv/{id}"),
            "append_to_response=credits,content_ratings",
        )?;
        let (season, episode) = match number {
            Number::Episode { season, first, .. } => {
                let s = self.get_once(&format!("tv/{id}/season/{season}"), "")?;
                let e = list_of(&s["episodes"])
                    .iter()
                    .find(|e| e["episode_number"].as_u64() == Some(u64::from(*first)))
                    .cloned();
                (s, e)
            }
            Number::Date(date) => {
                // A daily show's season is not its year: the one on air then.
                let season = list_of(&details["seasons"])
                    .iter()
                    .filter(|s| s["season_number"].as_u64() > Some(0))
                    .filter(|s| s["air_date"].as_str().is_some_and(|d| d <= date.as_str()))
                    .max_by_key(|s| s["air_date"].as_str().map(str::to_owned))
                    .and_then(|s| s["season_number"].as_u64());
                let s = match season {
                    Some(n) => self.get_once(&format!("tv/{id}/season/{n}"), "")?,
                    None => Value::Null,
                };
                let e = list_of(&s["episodes"])
                    .iter()
                    .find(|e| e["air_date"].as_str() == Some(date))
                    .cloned();
                (s, e)
            }
            Number::Extra => (Value::Null, None),
        };
        Ok(episode_response(
            &details,
            &season,
            episode.as_ref(),
            own,
            year,
            confidence,
        ))
    }
}

/// Text of a string or number.
fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn list_of(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn year_of(value: &Value) -> Option<i64> {
    value.as_str()?.get(..4)?.parse().ok()
}

/// What is searched for: movies or shows, and where TMDB keeps their names.
#[derive(Clone, Copy)]
struct Catalogue {
    path: &'static str,
    name: &'static str,
    original: &'static str,
    date: &'static str,
}

const MOVIES: Catalogue = Catalogue {
    path: "movie",
    name: "title",
    original: "original_title",
    date: "release_date",
};
const SHOWS: Catalogue = Catalogue {
    path: "tv",
    name: "name",
    original: "original_name",
    date: "first_air_date",
};

/// How a result was recognized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Match {
    /// By its title (or original title).
    Title,
    /// By its title in another spelling ([`titles::alike`]).
    Spelling,
    /// By another title TMDB lists for it.
    OtherTitle,
}

#[derive(Debug, Clone, PartialEq)]
struct Found {
    id: String,
    confidence: f64,
    by: Match,
}

/// Whether a result called `names` is the `wanted` one, in whatever spelling. One that
/// gives two names (`The Returned (Les Revenants)`) needs both.
fn is_called(wanted: &str, names: &[&str]) -> bool {
    let known = |name: &str| names.iter().any(|n| titles::alike(n, name));
    known(wanted) || titles::both_names(wanted).is_some_and(|(a, b)| known(a) && known(b))
}

/// The best of the results `is` accepts: the one closest to `year` (at most one off),
/// without a year the most popular one: `(result, confidence)`.
fn choose(
    list: &Value,
    year: Option<i64>,
    kind: Catalogue,
    is: impl Fn(&Value) -> bool,
) -> Option<(&Value, f64)> {
    let same: Vec<&Value> = list_of(&list["results"]).iter().filter(|r| is(r)).collect();
    let popularity = |r: &Value| r["popularity"].as_f64().unwrap_or(0.0);
    match year {
        Some(year) => same
            .iter()
            .filter_map(|r| Some((years_off(r, year, kind)?, *r)))
            .min_by(|(a, x), (b, y)| a.cmp(b).then(popularity(y).total_cmp(&popularity(x))))
            .map(|(off, r)| (r, if off == 0 { 0.9 } else { 0.8 })),
        None => same
            .iter()
            .copied()
            .max_by(|a, b| popularity(a).total_cmp(&popularity(b)))
            .map(|r| (r, if same.len() == 1 { 0.8 } else { 0.6 })),
    }
}

/// How many years a result is off, at most one.
fn years_off(result: &Value, year: i64, kind: Catalogue) -> Option<i64> {
    Some((year_of(&result[kind.date])? - year).abs()).filter(|off| *off <= 1)
}

/// The search result that is `title` of `year` by the names the search gives.
fn by_title(list: &Value, title: &str, year: Option<i64>, kind: Catalogue) -> Option<Found> {
    let found = |by, is: &dyn Fn(&[&str]) -> bool, most: f64| {
        let (result, confidence) = choose(list, year, kind, |r| {
            let names: Vec<&str> = [kind.name, kind.original]
                .iter()
                .filter_map(|k| r[*k].as_str())
                .collect();
            is(&names)
        })?;
        Some(Found {
            id: text(&result["id"])?,
            confidence: confidence.min(most),
            by,
        })
    };
    found(
        Match::Title,
        &|names| names.iter().any(|n| titles::same(n, title)),
        1.0,
    )
    .or_else(|| found(Match::Spelling, &|names| is_called(title, names), 0.8))
}

/// Every title TMDB lists for a movie or show, in any language.
fn other_titles(details: &Value) -> Vec<Value> {
    let other = &details["alternative_titles"];
    let listed = list_of(&other["results"])
        .iter()
        .chain(list_of(&other["titles"]))
        .map(|t| &t["title"]);
    let translated = list_of(&details["translations"]["translations"])
        .iter()
        .flat_map(|t| [&t["data"]["title"], &t["data"]["name"]]);
    listed
        .chain(translated)
        .filter(|t| t.as_str().is_some_and(|t| !t.trim().is_empty()))
        .cloned()
        .collect()
}

/// Collects tags and fields of an answer.
struct Answer {
    out: TagResponse,
    confidence: f64,
}

impl Answer {
    fn tag(&mut self, kind: &str, value: Option<String>) {
        if let Some(value) = value {
            self.out.tags.push(Tag {
                kind: kind.to_owned(),
                value,
                parent: None,
                confidence: self.confidence,
            });
        }
    }

    fn names(&mut self, kind: &str, list: &Value, max: usize) {
        for entry in list_of(list).iter().take(max) {
            self.tag(kind, text(&entry["name"]));
        }
    }

    fn field(&mut self, key: &str, value: Option<String>) {
        if let Some(value) = value {
            self.out.fields.insert(key.to_owned(), value);
        }
    }

    fn cover(&mut self, path: &Value) {
        if self.out.cover.is_none() {
            // "/abc.jpg": the slash is put back when it is downloaded.
            self.out.cover = path.as_str().map(|p| p.trim_start_matches('/').to_owned());
        }
    }
}

/// TV genres come in pairs ("Sci-Fi & Fantasy"): one tag each.
fn genres(answer: &mut Answer, list: &Value) {
    for genre in list_of(list) {
        let Some(name) = text(&genre["name"]) else {
            continue;
        };
        for part in name.split(" & ") {
            answer.tag("genre", Some(part.to_owned()));
        }
    }
}

/// The US age rating, else any.
fn certificate<'a>(list: &'a Value, of: impl Fn(&'a Value) -> Option<String>) -> Option<String> {
    let list = list_of(list);
    list.iter()
        .find(|r| r["iso_3166_1"].as_str() == Some("US"))
        .and_then(&of)
        .or_else(|| list.iter().find_map(&of))
}

/// `own`: the title the library has for it, to keep.
fn movie_response(movie: &Value, own: Option<&str>, confidence: f64) -> TagResponse {
    let Some(title) = own.map(str::to_owned).or_else(|| text(&movie["title"])) else {
        return TagResponse::default();
    };
    let year = year_of(&movie["release_date"]);
    let mut a = Answer {
        out: TagResponse::default(),
        confidence,
    };
    a.tag(MOVIE, Some(video::place_name(&title, year)));
    genres(&mut a, &movie["genres"]);
    for person in list_of(&movie["credits"]["crew"]) {
        if person["job"].as_str() == Some("Director") {
            a.tag("director", text(&person["name"]));
        }
    }
    a.names("cast", &movie["credits"]["cast"], MAX_CAST);
    a.tag("collection", text(&movie["belongs_to_collection"]["name"]));
    a.names("studio", &movie["production_companies"], MAX_STUDIOS);
    a.tag(
        "age_rating",
        certificate(&movie["release_dates"]["results"], |r| {
            list_of(&r["release_dates"])
                .iter()
                .find_map(|d| text(&d["certification"]))
        }),
    );
    a.tag("language", text(&movie["original_language"]));
    a.field("title", Some(title));
    a.field("year", year.map(|y| y.to_string()));
    a.field("runtime", text(&movie["runtime"]).filter(|r| r != "0"));
    a.cover(&movie["poster_path"]);
    a.out
}

fn episode_response(
    show: &Value,
    season: &Value,
    episode: Option<&Value>,
    own: Option<&str>,
    year: Option<i64>,
    confidence: f64,
) -> TagResponse {
    let Some(name) = own.map(str::to_owned).or_else(|| text(&show["name"])) else {
        return TagResponse::default();
    };
    let mut a = Answer {
        out: TagResponse::default(),
        confidence,
    };
    // With its year only when the library tells two shows of this name apart by it.
    a.tag(SHOW, Some(video::place_name(&name, year)));
    genres(&mut a, &show["genres"]);
    a.names("cast", &show["credits"]["cast"], MAX_CAST);
    a.names("network", &show["networks"], 1);
    a.tag(
        "age_rating",
        certificate(&show["content_ratings"]["results"], |r| text(&r["rating"])),
    );
    a.tag("language", text(&show["original_language"]));
    if let Some(episode) = episode {
        a.field("episode_title", text(&episode["name"]));
        a.field("aired", text(&episode["air_date"]));
        a.field("runtime", text(&episode["runtime"]).filter(|r| r != "0"));
    }
    a.cover(&season["poster_path"]);
    a.cover(&show["poster_path"]);
    a.out
}

impl TagProvider for Tmdb {
    fn id(&self) -> &str {
        &self.id
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn accepts(&self, _media_type: &str) -> bool {
        true // gated by the query: a file that names no movie or episode asks nothing
    }

    fn wants(&self) -> Wants {
        Wants::default()
    }

    fn cache_input(&self, req: &TagRequest) -> Option<String> {
        Some(format!("{:?}", Query::of(req)))
    }

    fn identifies(&self, levels: &[String]) -> bool {
        Shelf::of(levels.iter().map(String::as_str)).is_some()
    }

    fn subject(&self, req: &TagRequest) -> Option<Subject> {
        listed(req)?;
        let name = |name: &str, year: Option<i64>| format!("{}\0{year:?}", normalize_name(name));
        Some(match Query::plain(req) {
            Some(Query::Movie { title, year, .. }) => Subject {
                key: name(&title, year),
                shared: &[MOVIE, "title", "year"],
            },
            Some(Query::Episode { show, year, .. }) => Subject {
                key: name(&show, year),
                shared: &[SHOW],
            },
            None => Subject::only(req),
        })
    }

    fn unknown_key(&self, req: &TagRequest) -> String {
        let other = match Query::of(req) {
            Some(Query::Episode { show, year, .. }) => other_name(req, &show, year),
            _ => None,
        };
        format!("m{MATCHING}:{}", other.unwrap_or_default())
    }

    fn fetches_covers(&self) -> bool {
        true
    }

    fn cover(&self, reference: &str) -> Result<Option<Vec<u8>>> {
        let url = format!("{}/{reference}", self.images);
        let reply = http::get_bytes(&self.image_agent, &url, "image/*", MAX_ONLINE_COVER_BYTES)?;
        match reply.status {
            200..=299 => {
                let kind = reply.header("content-type").unwrap_or("image/");
                if !kind.trim().to_ascii_lowercase().starts_with("image/") {
                    return Err(Error::Provider(format!(
                        "TMDB sent {} instead of a poster",
                        super::config::printable(kind)
                    )));
                }
                Ok(Some(reply.body))
            }
            404 | 410 => Ok(None),
            status => Err(Error::Provider(format!(
                "TMDB answered HTTP {status} for a poster"
            ))),
        }
    }

    fn tag(&self, req: &TagRequest) -> Result<TagResponse> {
        let response = match Query::of(req) {
            None => return Ok(TagResponse::default()),
            Some(Query::Movie {
                title,
                year,
                tmdb,
                imdb,
            }) => self.movie(&title, year, tmdb.as_deref(), imdb.as_deref())?,
            Some(Query::Episode { show, year, number }) => {
                let (other, own) = if signal(req, SOURCE_HINT, SHOW).is_some() {
                    // The library's own name for the show stays.
                    let own = match Query::plain(req) {
                        Some(Query::Episode { show, .. }) => Some(show),
                        _ => None,
                    };
                    (None, own)
                } else {
                    (other_name(req, &show, year), None)
                };
                self.episode(&show, year, other.as_deref(), own.as_deref(), &number)?
            }
        };
        response
            .validated()
            .map_err(|e| Error::Provider(format!("TMDB: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{LibraryHint, RequestSignal};
    use serde_json::json;

    fn query(levels: &[&str], path: &str, signals: &[(&str, &str, &str)]) -> Option<Query> {
        Query::of(&TagRequest {
            hash: String::new(),
            path: path.to_owned(),
            name: String::new(),
            media_type: String::new(),
            library: LibraryHint {
                kind: String::new(),
                levels: levels.iter().map(|l| (*l).to_owned()).collect(),
                known: Default::default(),
            },
            signals: signals
                .iter()
                .map(|(source, key, value)| RequestSignal {
                    key: (*key).to_owned(),
                    value: (*value).to_owned(),
                    source: (*source).to_owned(),
                })
                .collect(),
            text: None,
        })
    }

    #[test]
    fn asks_about_what_the_user_the_nfo_or_the_name_says() {
        let movie = |title: &str, year, tmdb: Option<&str>| {
            Some(Query::Movie {
                title: title.into(),
                year,
                tmdb: tmdb.map(str::to_owned),
                imdb: None,
            })
        };
        let nfo = [("nfo", "title", "Alien"), ("nfo", "tmdb", "348")];
        let levels = ["movie"];
        assert_eq!(
            query(&levels, "Heat.1995.mkv", &[]),
            movie("Heat", Some(1995), None)
        );
        assert_eq!(
            query(&levels, "x.mkv", &nfo),
            movie("Alien", None, Some("348"))
        );
        let mut user = nfo.to_vec();
        user.push(("user", "movie", "Aliens (1986)"));
        assert_eq!(
            query(&levels, "x.mkv", &user),
            movie("Aliens", Some(1986), None)
        );
        assert_eq!(query(&levels, "Heat.srt", &[]), None);
        assert_eq!(query(&["publisher"], "Heat.mkv", &[]), None);

        let levels = ["show", "season"];
        assert_eq!(
            query(
                &levels,
                "Doctor Who (2005)/Season 1/Doctor Who S01E02.mkv",
                &[("nfo", "show_title", "Doctor Who")]
            ),
            Some(Query::Episode {
                show: "Doctor Who".into(),
                year: Some(2005),
                number: Number::Episode {
                    season: 1,
                    first: 2,
                    last: 2
                }
            })
        );
        assert_eq!(query(&levels, "Dark/Extras/Making of.mkv", &[]), None);
    }

    #[test]
    fn chooses_by_title_and_year() {
        let list = json!({"results": [
            {"id": 1, "title": "Dune", "release_date": "1984-12-14", "popularity": 20.0},
            {"id": 2, "title": "Dune", "release_date": "2021-09-15", "popularity": 90.0},
            {"id": 3, "title": "Dune: Part Two", "release_date": "2024-02-27", "popularity": 99.0}
        ]});
        let pick = |year| {
            by_title(&list, "Dune", year, MOVIES).map(|f| {
                assert_eq!(f.by, Match::Title);
                (f.id, f.confidence)
            })
        };
        assert_eq!(pick(Some(1984)), Some(("1".into(), 0.9)));
        assert_eq!(pick(Some(2020)), Some(("2".into(), 0.8)));
        assert_eq!(pick(Some(2000)), None);
        assert_eq!(pick(None), Some(("2".into(), 0.6)));
    }
}
