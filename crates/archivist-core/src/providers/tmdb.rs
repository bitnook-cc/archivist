//! The built-in TMDB look-up (themoviedb.org): titles, years, genres, cast and posters of
//! movies, and the names of TV episodes.
//!
//! **Query.** The movie or episode as the user placed it, else its `.nfo`, else its name
//! ([`crate::video`]): title and year, or show, season and episode; an IMDb or TMDB
//! number from the `.nfo` instead when there is one. No path or file name is sent.
//!
//! **Choosing.** Only results whose title (or original title) equals the query's count,
//! and whose year is at most one off (release dates differ by country). Without a year
//! the most popular one is taken, with less confidence.
//!
//! The key is TMDB's "API key" (sent in the address, so it is redacted from every
//! message) or its "API read access token" (sent as a header).

use super::{
    comics::Client,
    config::Parsed,
    http,
    limit::{RateLimiter, Window},
    secrets, Tag, TagProvider, TagRequest, TagResponse, Wants,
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

fn digits(text: &str) -> bool {
    !text.is_empty() && text.len() <= 10 && text.chars().all(|c| c.is_ascii_digit())
}

impl Query {
    fn of(req: &TagRequest) -> Option<Query> {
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
        let key = format!("{path}?{query}");
        if let Some(found) = self
            .memo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
        {
            return Ok(found.clone());
        }
        let value = self.get(path, query)?;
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
        let found = if let Some(id) = tmdb {
            Some((id.to_owned(), 0.95))
        } else if let Some(imdb) = imdb {
            let found = self.get(&format!("find/{imdb}"), "external_source=imdb_id")?;
            text(&found["movie_results"][0]["id"]).map(|id| (id, 0.95))
        } else {
            None
        };
        let found = match found {
            Some(found) => Some(found),
            None => {
                let query = format!("query={}&include_adult=false", http::encode(title));
                // Unfiltered by year: TMDB's may be one off.
                let list = self.get("search/movie", &query)?;
                choose(
                    &list,
                    title,
                    year,
                    "title",
                    "original_title",
                    "release_date",
                )
            }
        };
        let Some((id, confidence)) = found else {
            return Ok(TagResponse::default());
        };
        let movie = self.get(
            &format!("movie/{id}"),
            "append_to_response=credits,release_dates",
        )?;
        Ok(movie_response(&movie, confidence))
    }

    fn episode(&self, show: &str, year: Option<i64>, number: &Number) -> Result<TagResponse> {
        let list = self.get_once(
            "search/tv",
            &format!("query={}&include_adult=false", http::encode(show)),
        )?;
        let Some((id, confidence)) =
            choose(&list, show, year, "name", "original_name", "first_air_date")
        else {
            return Ok(TagResponse::default());
        };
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

/// The search result that is `title` of `year`: `(id, confidence)`.
fn choose(
    list: &Value,
    title: &str,
    year: Option<i64>,
    name: &str,
    original: &str,
    date: &str,
) -> Option<(String, f64)> {
    let wanted = normalize_name(title);
    let same: Vec<&Value> = list_of(&list["results"])
        .iter()
        .filter(|r| {
            [name, original]
                .iter()
                .any(|k| r[*k].as_str().is_some_and(|t| normalize_name(t) == wanted))
        })
        .collect();
    let popularity = |r: &Value| r["popularity"].as_f64().unwrap_or(0.0);
    let best = match year {
        Some(year) => same
            .iter()
            .filter_map(|r| Some(((year_of(&r[date])? - year).abs(), *r)))
            .filter(|(off, _)| *off <= 1)
            .min_by(|(a, x), (b, y)| a.cmp(b).then(popularity(y).total_cmp(&popularity(x))))
            .map(|(off, r)| (r, if off == 0 { 0.9 } else { 0.8 })),
        None => same
            .iter()
            .copied()
            .max_by(|a, b| popularity(a).total_cmp(&popularity(b)))
            .map(|r| (r, if same.len() == 1 { 0.8 } else { 0.6 })),
    };
    let (result, confidence) = best?;
    Some((text(&result["id"])?, confidence))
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

fn movie_response(movie: &Value, confidence: f64) -> TagResponse {
    let Some(title) = text(&movie["title"]) else {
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
    year: Option<i64>,
    confidence: f64,
) -> TagResponse {
    let Some(name) = text(&show["name"]) else {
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
            Some(Query::Episode { show, year, number }) => self.episode(&show, year, &number)?,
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
            choose(
                &list,
                "Dune",
                year,
                "title",
                "original_title",
                "release_date",
            )
        };
        assert_eq!(pick(Some(1984)), Some(("1".into(), 0.9)));
        assert_eq!(pick(Some(2020)), Some(("2".into(), 0.8)));
        assert_eq!(pick(Some(2000)), None);
        assert_eq!(pick(None), Some(("2".into(), 0.6)));
    }
}
