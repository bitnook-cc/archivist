//! The built-in ComicVine look-up (comics, <https://comicvine.gamespot.com/api/>):
//! the series name and issue number are sent (the year and publisher only choose among
//! the answers here); publisher, series, issue number, cover year and title come out.
//! Nothing else of the item is sent.
//!
//! Requests, all `GET` with `api_key` (saved for the origin), `format=json` and a
//! `field_list` that keeps answers small:
//!
//! 1. `/api/volumes/?filter=name:<series>`: candidates (`id`, `name`, `start_year`,
//!    `publisher.name`), memoized per run ([`comics::Memo`]);
//! 2. `/api/issues/?filter=volume:<id>,issue_number:<n>`: the issue (`id`,
//!    `issue_number`, `name`, `cover_date`, `store_date`);
//! 3. `/api/issue/4000-<id>/`: its tags (design §4.2): `character_credits`,
//!    `team_credits`, `story_arc_credits`, `concept_credits` (only names of known
//!    genres become tags) and `person_credits` (writers and artists by role). One
//!    request per issue found, to the `issue` resource (its own hourly allowance), cached
//!    with the answer like every request; `details = false` in `[providers.comicvine]`
//!    leaves it out.
//!
//! The volume's `start_year` is the series start year, the issue's `cover_date` its
//! release year. The mapping from ComicVine's JSON is in [`volume_of`], [`issue_of`]
//! and [`detail_tags`] only.
//!
//! Terms: non-commercial use with attribution; about 200 requests an hour per resource
//! and "velocity" limits, so requests are at least a second apart and each resource
//! keeps to 200 an hour; `420`/`429` answers are waited out (`Retry-After`). The API key
//! travels in the URL, so it is redacted from every message.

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

pub(crate) struct ComicVine {
    id: String,
    version: String,
    base: String,
    key: String,
    client: Client,
    volumes: RateLimiter,
    issues: RateLimiter,
    issue: RateLimiter,
    details: bool,
    memo: Memo,
}

/// ComicVine's `status_code` for a request that went through.
const OK: i64 = 1;

fn hourly(origin: &str) -> RateLimiter {
    if secrets::is_loopback(origin) {
        return RateLimiter::unlimited();
    }
    RateLimiter::new(
        vec![Window {
            limit: 200,
            per: Duration::from_secs(3600),
        }],
        Duration::ZERO,
        Duration::from_secs(120),
    )
}

fn velocity(origin: &str) -> RateLimiter {
    if secrets::is_loopback(origin) {
        return RateLimiter::unlimited();
    }
    RateLimiter::new(Vec::new(), Duration::from_secs(1), Duration::from_secs(120))
}

/// A value for ComicVine's `filter=field:value,…` syntax (`,` and `:` separate it).
fn filter_value(text: &str) -> String {
    text.replace([',', ':'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl ComicVine {
    /// `key`: the API key saved for the endpoint's own origin.
    pub fn new(
        id: &str,
        version: String,
        parsed: &Parsed,
        key: Option<String>,
    ) -> Result<ComicVine> {
        let endpoint = parsed.endpoint().unwrap_or_default();
        let origin = secrets::origin(&endpoint)?;
        let key = key
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty())
            .ok_or_else(|| Error::Provider("needs your ComicVine API key".into()))?;
        let agent = http::agent(&origin, Duration::from_secs(parsed.timeout_secs()));
        Ok(ComicVine {
            id: id.to_owned(),
            // 2: issue tags (characters, arcs, credits…); older answers lack them.
            version: format!("cv2-{version}"),
            base: endpoint.trim().trim_end_matches('/').to_owned(),
            client: Client::new(
                "ComicVine",
                agent,
                None,
                Some(key.clone()),
                velocity(&origin),
            ),
            volumes: hourly(&origin),
            issues: hourly(&origin),
            issue: hourly(&origin),
            details: parsed.def.details.unwrap_or(true),
            key,
            memo: Memo::default(),
        })
    }

    /// `GET /api/<resource>/?…` and its `results` list.
    fn get(&self, resource: &str, limiter: &RateLimiter, query: &str) -> Result<Vec<Value>> {
        Ok(self
            .get_results(resource, limiter, query)?
            .as_array()
            .cloned()
            .unwrap_or_default())
    }

    /// `GET /api/<resource>/?…` and its `results` (a list, or one object for a detail).
    fn get_results(&self, resource: &str, limiter: &RateLimiter, query: &str) -> Result<Value> {
        let url = format!(
            "{}/api/{resource}/?api_key={}&format=json&{query}",
            self.base,
            http::encode(&self.key)
        );
        let reply = self.client.get(&url, &[limiter])?;
        let value = self.client.json(&reply)?;
        match value["status_code"].as_i64() {
            Some(OK) | None => {}
            Some(100) => {
                return Err(Error::Provider(
                    "ComicVine refused the API key; check the key saved for it".into(),
                ))
            }
            Some(107) => {
                limiter.hold(Duration::from_secs(3600));
                return Err(Error::Provider(
                    "ComicVine's request limit is used up for now; try again in an hour".into(),
                ));
            }
            Some(code) => {
                let message = value["error"].as_str().unwrap_or("error");
                return Err(Error::Provider(format!(
                    "ComicVine answered {code}: {}",
                    self.client.redact(&http::excerpt(message, 200))
                )));
            }
        }
        Ok(value["results"].clone())
    }
}

/// One volume of a `/api/volumes/` list.
pub(crate) fn volume_of(item: &Value) -> Option<Series> {
    let id = comics::text(&item["id"])?;
    let (name, year_in_name) = comics::split_year(&comics::text(&item["name"])?);
    Some(Series {
        id,
        name,
        year_began: comics::text(&item["start_year"])
            .and_then(|y| comics::year_of(&y))
            .or(year_in_name),
        year_end: None,
        publisher: comics::text(&item["publisher"]["name"]),
        kind: None,
    })
}

/// One issue of a `/api/issues/` list.
pub(crate) fn issue_of(item: &Value) -> Option<Issue> {
    let number = comics::text(&item["issue_number"])?;
    let year = |key: &str| item[key].as_str().and_then(comics::year_of);
    Some(Issue {
        id: comics::text(&item["id"]),
        number,
        year: year("cover_date").or_else(|| year("store_date")),
        title: comics::text(&item["name"]),
        ..Issue::default()
    })
}

/// Tags of an issue's detail (`/api/issue/4000-<id>/`) added to `issue`.
pub(crate) fn detail_tags(issue: &mut Issue, detail: &Value) {
    let names = |key: &str| -> Vec<String> {
        detail[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| comics::text(&v["name"]))
            .collect()
    };
    for person in detail["person_credits"].as_array().into_iter().flatten() {
        let Some(name) = comics::text(&person["name"]) else {
            continue;
        };
        let roles = person["role"].as_str().unwrap_or_default();
        let mut kinds: Vec<&'static str> =
            roles.split(',').filter_map(comics::credit_kind).collect();
        kinds.dedup();
        for kind in kinds {
            issue.tag(kind, &name);
        }
        if issue.writer.is_none() && roles.split(',').any(|r| r.trim() == "writer") {
            issue.writer = Some(name.clone());
        }
    }
    for arc in names("story_arc_credits") {
        issue.tag("story_arc", &arc);
    }
    for character in names("character_credits") {
        issue.tag("characters", &character);
    }
    for team in names("team_credits") {
        issue.tag("team", &team);
    }
    for concept in names("concept_credits") {
        issue.tag("concept", &concept);
    }
}

impl ComicDb for ComicVine {
    fn find_series(&self, name: &str) -> Result<Vec<Series>> {
        let query = format!(
            "filter=name:{}&field_list=id,name,start_year,publisher,count_of_issues&limit=100",
            http::encode(&filter_value(name))
        );
        Ok(self
            .get("volumes", &self.volumes, &query)?
            .iter()
            .filter_map(volume_of)
            .collect())
    }

    fn find_issue(&self, series: &Series, number: &str) -> Result<Option<Issue>> {
        let query = format!(
            "filter=volume:{},issue_number:{}&field_list=id,name,issue_number,cover_date,store_date&limit=10",
            http::encode(&filter_value(&series.id)),
            http::encode(&filter_value(number))
        );
        let Some(mut issue) = self
            .get("issues", &self.issues, &query)?
            .iter()
            .find_map(issue_of)
        else {
            return Ok(None);
        };
        if let Some(id) = issue.id.clone().filter(|_| self.details) {
            let query = "field_list=id,character_credits,team_credits,story_arc_credits,\
                         concept_credits,person_credits";
            let detail = self.get_results(
                &format!("issue/4000-{}", http::encode(&filter_value(&id))),
                &self.issue,
                query,
            )?;
            detail_tags(&mut issue, &detail);
        }
        Ok(Some(issue))
    }
}

impl TagProvider for ComicVine {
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
        comics::tag(self, &self.memo, req).map_err(|e| match e {
            Error::Provider(message) => Error::Provider(self.client.redact(&message)),
            other => other,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comicvine_json_maps_to_volumes_and_issues() {
        let volume: Value = serde_json::from_str(
            r#"{"id": 91273, "name": "Batman", "start_year": "2016", "count_of_issues": 150,
                "publisher": {"id": 10, "name": "DC Comics"}}"#,
        )
        .unwrap();
        let s = volume_of(&volume).unwrap();
        assert_eq!(
            (s.id.as_str(), s.name.as_str(), s.year_began),
            ("91273", "Batman", Some(2016))
        );
        assert_eq!(s.publisher.as_deref(), Some("DC Comics"));
        let issue: Value = serde_json::from_str(
            r#"{"id": 1, "name": "I Am Gotham, Part One", "issue_number": "1", "cover_date": "2016-08-01"}"#,
        )
        .unwrap();
        let i = issue_of(&issue).unwrap();
        assert_eq!((i.number.as_str(), i.year), ("1", Some(2016)));
        assert_eq!(i.title.as_deref(), Some("I Am Gotham, Part One"));
        assert_eq!(
            filter_value("Batman: Year One, Part 2"),
            "Batman Year One Part 2"
        );
        assert_eq!(i.id.as_deref(), Some("1"));

        let detail: Value = serde_json::from_str(
            r#"{"id": 1,
                "person_credits": [{"id": 1, "name": "Tom King", "role": "writer"},
                                   {"id": 2, "name": "David Finch", "role": "penciler, cover"},
                                   {"id": 3, "name": "Deron Bennett", "role": "letterer"}],
                "character_credits": [{"id": 5, "name": "Batman"}, {"id": 6, "name": "Gotham Girl"}],
                "team_credits": [{"id": 7, "name": "Justice League"}],
                "story_arc_credits": [{"id": 8, "name": "I Am Gotham"}],
                "concept_credits": [{"id": 9, "name": "Superhero"}]}"#,
        )
        .unwrap();
        let mut issue = i.clone();
        detail_tags(&mut issue, &detail);
        assert_eq!(
            issue.tags,
            [
                ("writer", "Tom King".to_owned()),
                ("artist", "David Finch".to_owned()),
                ("story_arc", "I Am Gotham".to_owned()),
                ("characters", "Batman".to_owned()),
                ("characters", "Gotham Girl".to_owned()),
                ("team", "Justice League".to_owned()),
                ("concept", "Superhero".to_owned()),
            ]
        );
        assert_eq!(issue.writer.as_deref(), Some("Tom King"));
    }
}
