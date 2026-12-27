//! The built-in Metron look-up (comics, <https://metron.cloud/api/>): series name,
//! issue number, year and publisher go in; publisher, series, issue number, cover
//! year, title and writer come out. Nothing else of the item is sent.
//!
//! Requests, all `GET` with HTTP Basic auth (`user:password` saved for the origin) or a
//! Metron API token (a saved secret without `:` is sent as `Bearer`):
//!
//! 1. `/api/series/?name=<series>`: candidates (`series` is the display name,
//!    `Batman (2016)`; `year_began`, `year_end`, `publisher.name`, `series_type.name`),
//!    up to [`MAX_PAGES`] pages, memoized per run ([`comics::Memo`]);
//! 2. `/api/issue/?series_id=<id>&number=<n>`: the issue (`id`, `number`,
//!    `cover_date`, `store_date`);
//! 3. `/api/issue/<id>/`: its title (`name` = story titles, `title` = collection
//!    title), credits (`creator` with `role[].name`: writers and artists become tags),
//!    and its tags: `series.genres`, `arcs`, `universes`, `imprint`, `characters`,
//!    `teams` (design §4.2). No extra request: the detail was read already.
//!
//! The mapping from Metron's JSON is in [`series_of`] and [`issue_of`] only.
//!
//! Limits: Metron allows 20 requests a minute and 5,000 a day per user (its own
//! documentation; the counters are also sent as `X-RateLimit-*` headers, which are
//! followed, and `429` answers carry `Retry-After`). This client keeps to 20 / minute
//! and 5,000 / day per run.

use super::{
    comics::{self, Client, ComicDb, Issue, Memo, Series},
    config::Parsed,
    http,
    limit::{RateLimiter, Window},
    secrets, Subject, TagProvider, TagRequest, TagResponse, Wants,
};
use crate::{Error, Result};
use serde_json::Value;
use std::time::Duration;

/// Pages of series results read for one name.
const MAX_PAGES: usize = 3;

pub(crate) struct Metron {
    id: String,
    version: String,
    base: String,
    origin: String,
    client: Client,
    memo: Memo,
}

/// `Authorization` for a saved secret: `user:password` → Basic, a token → Bearer.
pub(crate) fn authorization(secret: &str) -> String {
    if secret.contains(':') {
        format!("Basic {}", comics::base64(secret.as_bytes()))
    } else {
        format!("Bearer {}", secret.trim())
    }
}

fn limiter(origin: &str) -> RateLimiter {
    if secrets::is_loopback(origin) {
        return RateLimiter::unlimited();
    }
    RateLimiter::new(
        vec![
            Window {
                limit: 20,
                per: Duration::from_secs(60),
            },
            Window {
                limit: 5_000,
                per: Duration::from_secs(24 * 3600),
            },
        ],
        Duration::from_millis(250),
        Duration::from_secs(120),
    )
}

impl Metron {
    /// `secret`: the login (or token) saved for the endpoint's own origin.
    pub fn new(
        id: &str,
        version: String,
        parsed: &Parsed,
        secret: Option<String>,
    ) -> Result<Metron> {
        let endpoint = parsed.endpoint().unwrap_or_default();
        let origin = secrets::origin(&endpoint)?;
        let secret = secret.ok_or_else(|| Error::Provider("needs your Metron login".into()))?;
        let agent = http::agent(&origin, Duration::from_secs(parsed.timeout_secs()));
        Ok(Metron {
            id: id.to_owned(),
            // 2: issue tags (arcs, credits, characters, genres…); older answers lack them.
            version: format!("metron2-{version}"),
            base: endpoint.trim().trim_end_matches('/').to_owned(),
            client: Client::new(
                "Metron",
                agent,
                Some(authorization(&secret)),
                Some(secret),
                limiter(&origin),
            ),
            origin,
            memo: Memo::default(),
        })
    }

    fn get(&self, url: &str) -> Result<Value> {
        let reply = self.client.get(url, &[])?;
        self.client.json(&reply)
    }
}

/// One series of a `/api/series/` list.
pub(crate) fn series_of(item: &Value) -> Option<Series> {
    let id = comics::text(&item["id"])?;
    let display = comics::text(&item["series"]).or_else(|| comics::text(&item["name"]))?;
    let (name, year_in_name) = comics::split_year(&display);
    let year = |v: &Value| v.as_i64().and_then(|y| i32::try_from(y).ok());
    Some(Series {
        id,
        name,
        year_began: year(&item["year_began"]).or(year_in_name),
        year_end: year(&item["year_end"]),
        publisher: comics::text(&item["publisher"]["name"]),
        kind: comics::text(&item["series_type"]["name"]),
    })
}

/// An issue from a `/api/issue/` list entry and (optionally) its detail.
pub(crate) fn issue_of(item: &Value, detail: Option<&Value>) -> Option<Issue> {
    let number = comics::text(&item["number"])?;
    let date = |key: &str| {
        detail
            .and_then(|d| d[key].as_str())
            .or_else(|| item[key].as_str())
            .and_then(comics::year_of)
    };
    let mut issue = Issue {
        id: comics::text(&item["id"]),
        number,
        year: date("cover_date").or_else(|| date("store_date")),
        ..Issue::default()
    };
    if let Some(detail) = detail {
        issue.title = detail["name"]
            .as_array()
            .and_then(|names| names.iter().find_map(comics::text))
            .or_else(|| comics::text(&detail["title"]));
        issue.writer = detail["credits"].as_array().and_then(|credits| {
            credits.iter().find_map(|credit| {
                let writes = credit["role"].as_array().is_some_and(|roles| {
                    roles.iter().any(|r| {
                        r["name"]
                            .as_str()
                            .is_some_and(|n| n.eq_ignore_ascii_case("writer"))
                    })
                });
                writes.then(|| comics::text(&credit["creator"])).flatten()
            })
        });
        // Tags, all from the same answer (design §4.2).
        let names = |value: &Value| -> Vec<String> {
            value
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| comics::text(&v["name"]).or_else(|| comics::text(v)))
                .collect()
        };
        for credit in detail["credits"].as_array().into_iter().flatten() {
            let Some(creator) = comics::text(&credit["creator"]) else {
                continue;
            };
            let mut kinds: Vec<&'static str> = credit["role"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|r| r["name"].as_str().and_then(comics::credit_kind))
                .collect();
            kinds.dedup();
            for kind in kinds {
                issue.tag(kind, &creator);
            }
        }
        for genre in names(&detail["series"]["genres"]) {
            issue.tag("genre", &genre);
        }
        for arc in names(&detail["arcs"]) {
            issue.tag("story_arc", &arc);
        }
        for universe in names(&detail["universes"]) {
            issue.tag("universe", &universe);
        }
        if let Some(imprint) = comics::text(&detail["imprint"]["name"]) {
            issue.tag("imprint", &imprint);
        }
        for character in names(&detail["characters"]) {
            issue.tag("characters", &character);
        }
        for team in names(&detail["teams"]) {
            issue.tag("team", &team);
        }
    }
    Some(issue)
}

impl ComicDb for Metron {
    fn find_series(&self, name: &str) -> Result<Vec<Series>> {
        let mut url = format!("{}/api/series/?name={}", self.base, http::encode(name));
        let mut out = Vec::new();
        for _ in 0..MAX_PAGES {
            let page = self.get(&url)?;
            out.extend(
                page["results"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(series_of),
            );
            // Follow `next` only on the same origin (never send the login elsewhere).
            match page["next"].as_str() {
                Some(next) if secrets::origin(next).is_ok_and(|o| o == self.origin) => {
                    url = next.to_owned();
                }
                _ => break,
            }
        }
        Ok(out)
    }

    fn find_issue(&self, series: &Series, number: &str) -> Result<Option<Issue>> {
        let url = format!(
            "{}/api/issue/?series_id={}&number={}",
            self.base,
            http::encode(&series.id),
            http::encode(number)
        );
        let list = self.get(&url)?;
        let Some(item) = list["results"].as_array().and_then(|r| r.first()) else {
            return Ok(None);
        };
        let detail = match comics::text(&item["id"]) {
            Some(id) => {
                Some(self.get(&format!("{}/api/issue/{}/", self.base, http::encode(&id)))?)
            }
            None => None,
        };
        Ok(issue_of(item, detail.as_ref()))
    }
}

impl TagProvider for Metron {
    fn id(&self) -> &str {
        &self.id
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn accepts(&self, _media_type: &str) -> bool {
        true // gated by the signals: an item without a series makes no request
    }

    fn wants(&self) -> Wants {
        // Known names stay on this computer: they only pick the series' spelling.
        Wants {
            known: true,
            ..Wants::default()
        }
    }

    fn cache_input(&self, req: &TagRequest) -> Option<String> {
        Some(comics::cache_input(req))
    }

    fn identifies(&self, levels: &[String]) -> bool {
        comics::identifies(levels)
    }

    fn subject(&self, req: &TagRequest) -> Option<Subject> {
        Some(comics::subject(req))
    }

    fn tag(&self, req: &TagRequest) -> Result<TagResponse> {
        comics::tag(self, &self.memo, req)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metron_json_maps_to_series_and_issues() {
        let item: Value = serde_json::from_str(
            r#"{"id": 1, "series": "Batman (2016)", "year_began": 2016, "year_end": null,
                "volume": 3, "issue_count": 150, "publisher": {"id": 2, "name": "DC Comics"},
                "series_type": {"id": 1, "name": "Ongoing Series"}}"#,
        )
        .unwrap();
        let s = series_of(&item).unwrap();
        assert_eq!((s.id.as_str(), s.name.as_str()), ("1", "Batman"));
        assert_eq!((s.year_began, s.year_end), (Some(2016), None));
        assert_eq!(s.publisher.as_deref(), Some("DC Comics"));
        assert_eq!(s.kind.as_deref(), Some("Ongoing Series"));

        let list: Value = serde_json::from_str(
            r#"{"id": 50, "number": "1", "issue": "Batman (2016) #1", "cover_date": "2016-08-01",
                "store_date": "2016-06-15", "series": {"id": 1, "name": "Batman", "volume": 3, "year_began": 2016}}"#,
        )
        .unwrap();
        let detail: Value = serde_json::from_str(
            r#"{"id": 50, "number": "1", "title": "", "name": ["I Am Gotham, Part One"],
                "cover_date": "2016-08-01",
                "credits": [{"id": 1, "creator": "David Finch", "role": [{"id": 3, "name": "Artist"}]},
                            {"id": 2, "creator": "Tom King", "role": [{"id": 1, "name": "Writer"}]}]}"#,
        )
        .unwrap();
        let issue = issue_of(&list, Some(&detail)).unwrap();
        assert_eq!(issue.number, "1");
        assert_eq!(issue.year, Some(2016));
        assert_eq!(issue.title.as_deref(), Some("I Am Gotham, Part One"));
        assert_eq!(issue.writer.as_deref(), Some("Tom King"));
        assert_eq!(
            issue.tags,
            [
                ("artist", "David Finch".to_owned()),
                ("writer", "Tom King".to_owned())
            ]
        );
        let full: Value = serde_json::from_str(
            r#"{"id": 50, "number": "1", "name": ["Pilot"],
                "series": {"id": 1, "name": "Batman", "genres": [{"id": 1, "name": "Super-Hero"}]},
                "imprint": {"id": 4, "name": "Black Label"},
                "arcs": [{"id": 9, "name": "I Am Gotham"}],
                "universes": [{"id": 2, "name": "Earth 2"}],
                "characters": [{"id": 1, "name": "Batman"}, {"id": 2, "name": "Alfred Pennyworth"}],
                "teams": [{"id": 3, "name": "Justice League"}],
                "credits": [{"id": 1, "creator": "Tom King",
                             "role": [{"id": 1, "name": "Writer"}, {"id": 9, "name": "Cover"}]},
                            {"id": 2, "creator": "Jordie Bellaire", "role": [{"id": 5, "name": "Colorist"}]}]}"#,
        )
        .unwrap();
        let issue = issue_of(&list, Some(&full)).unwrap();
        let of = |kind: &str| -> Vec<&str> {
            issue
                .tags
                .iter()
                .filter(|(k, _)| *k == kind)
                .map(|(_, v)| v.as_str())
                .collect()
        };
        assert_eq!(of("writer"), ["Tom King"]);
        assert_eq!(of("artist"), ["Jordie Bellaire"]);
        assert_eq!(of("genre"), ["Super-Hero"]);
        assert_eq!(of("imprint"), ["Black Label"]);
        assert_eq!(of("story_arc"), ["I Am Gotham"]);
        assert_eq!(of("universe"), ["Earth 2"]);
        assert_eq!(of("characters"), ["Batman", "Alfred Pennyworth"]);
        assert_eq!(of("team"), ["Justice League"]);
        assert!(series_of(&serde_json::json!({"series": "x"})).is_none());
    }

    #[test]
    fn logins_and_tokens() {
        assert_eq!(
            authorization("me:pw:x"),
            format!("Basic {}", comics::base64(b"me:pw:x"))
        );
        assert_eq!(authorization("tok123"), "Bearer tok123");
    }
}
