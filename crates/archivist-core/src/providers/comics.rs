//! What the comic databases (Metron, ComicVine) have in common: the query taken from
//! an item's signals, choosing a series among the database's candidates, the answer
//! and its confidence, an in-run memo of series look-ups, and an HTTP client that keeps
//! to the service's rate limits.
//!
//! **Query.** Series name, issue number (else the volume number of a collected
//! edition), year and publisher, from ComicInfo first, then the file name. Nothing else
//! of the item is sent: no path, no file name, no text. An item without a series makes
//! no request.
//!
//! **Choosing.** Only series whose normalized name equals the query's are candidates
//! (no fuzzy guesses). One candidate is taken as is. Several are narrowed by the kind
//! of series (collected editions for a volume number, others for an issue number), the
//! publisher, and the year (the series ran in it; then the latest one started by
//! then). Without anything to tell them apart the answer names the series (low
//! confidence) and no issue.
//!
//! **Naming.** Series are named as the database names them without a year
//! (`Batman`), like the library's other evidence (file names, ComicInfo). When the
//! library already knows the series as `Batman (2016)`, that name is used.
//!
//! **Confidence.** Exact name, one candidate, the issue found and its cover year
//! matching: 0.9 (0.85 without a year to check). Chosen among several: 0.8 with a
//! matching year, else 0.7. Series without the issue: 0.6. A cover year that
//! contradicts the file's: 0.5 and no issue fields. Ambiguous: 0.5. Resolution caps
//! these further unless they name known nodes (`analyze::resolve::PROVIDER_CAP`).

use super::{
    http::{self, Reply},
    limit::{human, RateLimiter},
    signal, Subject, Tag, TagRequest, TagResponse, SOURCE_HINT,
};
use crate::{ontology::normalize::normalize_name, Error, Result};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// What the consent text says these services receive (review P7): exactly what
/// [`Query`] puts into a request URL. The year and publisher only choose among the
/// answers on this computer and are never sent.
pub(crate) const SENDS: &str = "the series name and the issue (or volume) number";

/// What is looked up for one item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Query {
    pub series: String,
    /// The issue number (`1`, `12.1`), leading zeros dropped.
    pub number: Option<String>,
    /// `issue`, or `volume` when the number is a collected edition's volume.
    pub number_key: &'static str,
    pub year: Option<i32>,
    pub publisher: Option<String>,
}

/// Signal sources in the order they are trusted for the query.
const SOURCES: &[&str] = &["user", "comicinfo", "filename"];

fn best<'a>(req: &'a TagRequest, key: &str) -> Option<&'a str> {
    SOURCES.iter().find_map(|source| {
        req.signals
            .iter()
            .find(|s| s.source == *source && s.key == key && !s.value.trim().is_empty())
            .map(|s| s.value.trim())
    })
}

/// `#001` → `1`, `0` → `0`, `12.5` → `12.5`.
pub(crate) fn issue_number(text: &str) -> Option<String> {
    let text = text.trim().trim_start_matches('#').trim();
    if text.is_empty() {
        return None;
    }
    let trimmed = text.trim_start_matches('0');
    Some(if trimmed.is_empty() || trimmed.starts_with('.') {
        format!("0{trimmed}")
    } else {
        trimmed.to_owned()
    })
}

pub(crate) fn year_of(text: &str) -> Option<i32> {
    let digits: String = text.trim().chars().take(4).collect();
    let year: i32 = digits.parse().ok()?;
    (1800..=2200).contains(&year).then_some(year)
}

/// The query of a request (`None`: no series, nothing to ask).
pub(crate) fn query(req: &TagRequest) -> Option<Query> {
    // What a model said comes first, but numbers from the file count more.
    let hint = |key: &str| signal(req, SOURCE_HINT, key);
    let series = match hint("series") {
        Some(name) => split_year(name).0,
        None => best(req, "series")?.to_owned(),
    };
    let (number, number_key) = match best(req, "issue").and_then(issue_number) {
        Some(n) => (Some(n), "issue"),
        // A filename's volume (`Saga v03`) is a collected edition's number; ComicInfo's
        // <Volume> is the series volume (often its start year), never sent as one.
        None => match req
            .signals
            .iter()
            .find(|s| s.source == "filename" && s.key == "volume")
            .and_then(|s| issue_number(&s.value))
        {
            Some(n) => (Some(n), "volume"),
            None => match hint("volume").and_then(issue_number) {
                Some(n) if hint("issue").is_none() => (Some(n), "volume"),
                _ => (hint("issue").and_then(issue_number), "issue"),
            },
        },
    };
    Some(Query {
        series,
        number,
        number_key,
        year: best(req, "year").or(hint("year")).and_then(year_of),
        publisher: hint("publisher")
            .or(best(req, "publisher"))
            .map(str::to_owned),
    })
}

/// The issues of a series are one question to a model.
pub(crate) fn subject(req: &TagRequest) -> Subject {
    match query(req) {
        Some(q) => Subject {
            key: format!(
                "{}\0{}",
                normalize_name(&q.series),
                normalize_name(&q.publisher.unwrap_or_default())
            ),
            shared: &["publisher", "series"],
        },
        None => Subject::only(req),
    }
}

/// Whether the comic databases know what a library with these levels holds.
pub(crate) fn identifies(levels: &[String]) -> bool {
    levels.iter().any(|l| l == "series") && !levels.iter().any(|l| l == "author")
}

/// What an answer of a comic database depends on (review P9): the query, so a corrected
/// file name or ComicInfo asks again, while unrelated changes do not.
pub(crate) fn cache_input(req: &TagRequest) -> String {
    match query(req) {
        Some(q) => format!(
            "{}\0{}\0{}\0{}\0{}",
            q.series,
            q.number.unwrap_or_default(),
            q.number_key,
            q.year.map(|y| y.to_string()).unwrap_or_default(),
            q.publisher.unwrap_or_default()
        ),
        None => String::new(),
    }
}

/// A series (Metron) or volume (ComicVine) the database offers.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Series {
    pub id: String,
    /// Without a year (`Batman`).
    pub name: String,
    pub year_began: Option<i32>,
    pub year_end: Option<i32>,
    pub publisher: Option<String>,
    /// Metron's series type (`Single Issue`, `Trade Paperback`, …).
    pub kind: Option<String>,
}

/// An issue found in a series.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Issue {
    /// The database's id of the issue (to read its details).
    pub id: Option<String>,
    pub number: String,
    /// Cover year (else store year).
    pub year: Option<i32>,
    pub title: Option<String>,
    pub writer: Option<String>,
    /// Tags of the issue (design §4.2): `(type, value)`, with types `writer`, `artist`,
    /// `characters`, `team`, `story_arc`, `universe`, `genre`, `concept`, `imprint`.
    pub tags: Vec<(&'static str, String)>,
}

/// Most values of one tag type kept from an answer (an issue may list a hundred
/// characters; an answer holds at most `MAX_TAGS` tags).
const MAX_PER_TYPE: &[(&str, usize)] = &[
    ("characters", 25),
    ("team", 8),
    ("concept", 8),
    ("writer", 6),
    ("artist", 10),
    ("story_arc", 6),
    ("universe", 4),
    ("genre", 8),
    ("imprint", 1),
];

impl Issue {
    /// Add a tag unless it is there already or its type is full.
    pub(crate) fn tag(&mut self, kind: &'static str, value: &str) {
        let value = value.trim();
        if value.is_empty() {
            return;
        }
        let max = MAX_PER_TYPE
            .iter()
            .find(|(k, _)| *k == kind)
            .map_or(5, |(_, n)| *n);
        let same = self.tags.iter().filter(|(k, _)| *k == kind);
        if same.clone().count() >= max || same.clone().any(|(_, v)| v.eq_ignore_ascii_case(value)) {
            return;
        }
        self.tags.push((kind, value.to_owned()));
    }
}

/// A credit's role as a tag type: writers and the people who draw (`penciler`,
/// `inker`, `colorist`, `artist`); others (letterers, editors, covers) are left out.
pub(crate) fn credit_kind(role: &str) -> Option<&'static str> {
    let role = role.trim().to_ascii_lowercase();
    match role.as_str() {
        "writer" | "script" | "story" | "plot" | "scripter" => Some("writer"),
        "artist" | "penciler" | "penciller" | "pencils" | "inker" | "inks" | "colorist"
        | "colors" | "colourist" | "illustrator" => Some("artist"),
        _ => None,
    }
}

/// `Batman (2016)` → (`Batman`, 2016).
pub(crate) fn split_year(display: &str) -> (String, Option<i32>) {
    let display = display.trim();
    if let Some(open) = display.rfind(" (") {
        let inside = &display[open + 2..];
        if let Some(year) = inside.strip_suffix(')') {
            if year.len() == 4 && year.chars().all(|c| c.is_ascii_digit()) {
                return (display[..open].trim().to_owned(), year.parse().ok());
            }
        }
    }
    (display.to_owned(), None)
}

fn publisher_matches(a: &str, b: &str) -> bool {
    let (a, b) = (normalize_name(a), normalize_name(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let words = |s: &str| format!(" {s} ");
    a == b || words(&a).contains(&words(&b)) || words(&b).contains(&words(&a))
}

fn is_collected(kind: &str) -> bool {
    let kind = kind.to_ascii_lowercase();
    [
        "trade paperback",
        "hardcover",
        "graphic novel",
        "omnibus",
        "digital chapter",
    ]
    .iter()
    .any(|k| kind.contains(k))
}

/// Which candidate an item belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pick {
    /// `exact`: the only series of that name (nothing had to be told apart).
    One {
        index: usize,
        exact: bool,
    },
    /// Several series of that name and nothing to tell them apart.
    Ambiguous(Vec<usize>),
    NoMatch,
}

pub(crate) fn pick(query: &Query, candidates: &[Series]) -> Pick {
    let wanted = normalize_name(&query.series);
    let mut names: Vec<usize> = (0..candidates.len())
        .filter(|&i| normalize_name(&candidates[i].name) == wanted)
        .collect();
    // The same series listed twice (pages overlapping) counts once.
    names.dedup_by(|a, b| candidates[*a].id == candidates[*b].id);
    match names.len() {
        0 => return Pick::NoMatch,
        1 => {
            return Pick::One {
                index: names[0],
                exact: true,
            }
        }
        _ => {}
    }
    // Narrow by a step only when something is left afterwards.
    let narrow = |set: &mut Vec<usize>, keep: &dyn Fn(&Series) -> bool| {
        let kept: Vec<usize> = set
            .iter()
            .copied()
            .filter(|&i| keep(&candidates[i]))
            .collect();
        if !kept.is_empty() {
            *set = kept;
        }
    };
    let mut set = names.clone();
    if query.number.is_some() {
        let collected = query.number_key == "volume";
        narrow(&mut set, &|s| {
            s.kind
                .as_deref()
                .is_none_or(|kind| is_collected(kind) == collected)
        });
    }
    if let Some(publisher) = &query.publisher {
        narrow(&mut set, &|s| {
            s.publisher
                .as_deref()
                .is_some_and(|p| publisher_matches(p, publisher))
        });
    }
    if let Some(year) = query.year {
        let ran = |s: &Series| {
            s.year_began.is_some_and(|began| began <= year)
                && s.year_end.is_none_or(|end| year <= end)
        };
        let running: Vec<usize> = set
            .iter()
            .copied()
            .filter(|&i| ran(&candidates[i]))
            .collect();
        if running.is_empty() {
            return Pick::Ambiguous(set);
        }
        set = running;
        if set.len() > 1 {
            // The latest series started by then (a relaunch takes over the name).
            let latest = set
                .iter()
                .filter_map(|&i| candidates[i].year_began)
                .max()
                .unwrap_or_default();
            let newest: Vec<usize> = set
                .iter()
                .copied()
                .filter(|&i| candidates[i].year_began == Some(latest))
                .collect();
            set = newest;
        }
    }
    match set.as_slice() {
        [index] => Pick::One {
            index: *index,
            exact: false,
        },
        _ => Pick::Ambiguous(set),
    }
}

/// The name the answer uses for `series`: `Name (YYYY)` when the library already knows
/// it that way, else the plain name.
fn series_name(series: &Series, req: &TagRequest) -> String {
    if let Some(year) = series.year_began {
        let with_year = format!("{} ({year})", series.name);
        let wanted = normalize_name(&with_year);
        if let Some(known) = req
            .library
            .known
            .get("series")
            .and_then(|names| names.iter().find(|n| normalize_name(n) == wanted))
        {
            return known.clone();
        }
    }
    series.name.clone()
}

fn tags(publisher: Option<&str>, series: String, confidence: f64) -> Vec<Tag> {
    let publisher = publisher.map(str::trim).filter(|p| !p.is_empty());
    let mut out = Vec::new();
    if let Some(p) = publisher {
        out.push(Tag {
            kind: "publisher".into(),
            value: p.to_owned(),
            parent: None,
            confidence,
        });
    }
    out.push(Tag {
        kind: "series".into(),
        value: series,
        parent: publisher.map(str::to_owned),
        confidence,
    });
    out
}

/// The answer for `query` given the candidates, the pick and the issue found.
pub(crate) fn answer(
    query: &Query,
    req: &TagRequest,
    candidates: &[Series],
    pick: &Pick,
    issue: Option<&Issue>,
) -> TagResponse {
    let mut response = TagResponse::default();
    match pick {
        Pick::NoMatch => {}
        Pick::Ambiguous(set) => {
            let Some(&first) = set.first() else {
                return response;
            };
            let publishers: Vec<&str> = set
                .iter()
                .filter_map(|&i| candidates[i].publisher.as_deref())
                .collect();
            let shared = (publishers.len() == set.len()
                && publishers
                    .iter()
                    .all(|p| publisher_matches(p, publishers[0])))
            .then(|| publishers[0]);
            response.tags = tags(shared, candidates[first].name.clone(), 0.5);
        }
        Pick::One { index, exact } => {
            let series = &candidates[*index];
            let year_ok = match (query.year, issue.and_then(|i| i.year)) {
                (Some(want), Some(got)) => Some((want - got).abs() <= 1),
                _ => None,
            };
            let confidence = match (issue.is_some(), *exact, year_ok) {
                (false, _, _) => 0.6,
                (true, _, Some(false)) => 0.5,
                (true, true, Some(true)) => 0.9,
                (true, true, None) => 0.85,
                (true, false, Some(true)) => 0.8,
                (true, false, None) => 0.7,
            };
            response.tags = tags(
                series.publisher.as_deref(),
                series_name(series, req),
                confidence,
            );
            if let Some(issue) = issue.filter(|_| year_ok != Some(false)) {
                let fields = &mut response.fields;
                fields.insert(query.number_key.to_owned(), issue.number.clone());
                if let Some(year) = issue.year {
                    fields.insert("year".into(), year.to_string());
                }
                // A collected edition's title is not the first issue's.
                if query.number_key == "issue" {
                    if let Some(title) = issue.title.as_deref().filter(|t| !t.trim().is_empty()) {
                        fields.insert("title".into(), title.trim().to_owned());
                    }
                }
                if let Some(writer) = &issue.writer {
                    fields.insert("writer".into(), writer.clone());
                }
                if let Some(year) = series.year_began {
                    fields.insert("series_year".into(), year.to_string());
                }
                for (kind, value) in &issue.tags {
                    response.tags.push(Tag {
                        kind: (*kind).to_owned(),
                        value: value.clone(),
                        parent: None,
                        confidence,
                    });
                }
            }
        }
    }
    response
}

/// A comic database.
pub(crate) trait ComicDb: Send + Sync {
    /// Series (volumes) whose name matches `name` (the database's own search).
    fn find_series(&self, name: &str) -> Result<Vec<Series>>;
    /// Issue `number` of `series`, if the database has it.
    fn find_issue(&self, series: &Series, number: &str) -> Result<Option<Issue>>;
}

/// Series look-ups of one run, by normalized name: fifty issues of one series cost one
/// series request.
#[derive(Debug, Default)]
pub(crate) struct Memo {
    series: Mutex<HashMap<String, Arc<Vec<Series>>>>,
}

impl Memo {
    fn series(&self, db: &dyn ComicDb, name: &str) -> Result<Arc<Vec<Series>>> {
        let key = normalize_name(name);
        if let Some(found) = self
            .series
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
        {
            return Ok(found.clone());
        }
        let found = Arc::new(db.find_series(name)?);
        self.series
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, found.clone());
        Ok(found)
    }
}

/// Answer one request from `db`.
pub(crate) fn tag(db: &dyn ComicDb, memo: &Memo, req: &TagRequest) -> Result<TagResponse> {
    let Some(query) = query(req) else {
        return Ok(TagResponse::default());
    };
    let candidates = memo.series(db, &query.series)?;
    let pick = pick(&query, &candidates);
    let issue = match (&pick, &query.number) {
        (Pick::One { index, .. }, Some(number)) => db.find_issue(&candidates[*index], number)?,
        _ => None,
    };
    answer(&query, req, &candidates, &pick, issue.as_ref())
        .validated()
        .map_err(Error::Provider)
}

/// A client for one service: its agent, an `Authorization` value, the service-wide
/// limiter, the secret to keep out of messages.
pub(crate) struct Client {
    pub service: &'static str,
    agent: ureq::Agent,
    authorization: Option<String>,
    /// Kept out of every error message (ComicVine sends it as a query parameter).
    secret: Option<String>,
    limiter: RateLimiter,
}

/// Statuses that mean "slow down".
const THROTTLED: &[u16] = &[420, 429];
/// Throttled answers retried per request.
const MAX_RETRIES: usize = 3;

impl Client {
    pub fn new(
        service: &'static str,
        agent: ureq::Agent,
        authorization: Option<String>,
        secret: Option<String>,
        limiter: RateLimiter,
    ) -> Client {
        Client {
            service,
            agent,
            authorization,
            secret,
            limiter,
        }
    }

    /// `text` without the secret (as is or URL-encoded).
    pub fn redact(&self, text: &str) -> String {
        match self.secret.as_deref().filter(|s| !s.is_empty()) {
            Some(secret) => text
                .replace(secret, "[redacted]")
                .replace(&http::encode(secret), "[redacted]"),
            None => text.to_owned(),
        }
    }

    fn used_up(&self, wait: Duration) -> Error {
        Error::Provider(format!(
            "{}'s request limit is used up for now; try again in {}",
            self.service,
            human(wait)
        ))
    }

    /// `GET url` within the service's limits and `extra` ones (a resource's own),
    /// waiting out `429`/`420` answers (`Retry-After`) when that is short.
    pub fn get(&self, url: &str, extra: &[&RateLimiter]) -> Result<Reply> {
        for _ in 0..MAX_RETRIES {
            for limiter in extra.iter().copied().chain([&self.limiter]) {
                limiter.acquire().map_err(|wait| self.used_up(wait))?;
            }
            let reply =
                http::get_with(&self.agent, url, self.authorization.as_deref()).map_err(|e| {
                    Error::Provider(format!("{}: {}", self.service, self.redact(&e.to_string())))
                })?;
            self.follow_counters(&reply);
            if !THROTTLED.contains(&reply.status) {
                return Ok(reply);
            }
            let delay = reply.retry_after().unwrap_or(Duration::from_secs(60));
            for limiter in extra.iter().copied().chain([&self.limiter]) {
                limiter.hold(delay);
            }
            if delay > self.limiter.max_wait() {
                return Err(self.used_up(delay));
            }
            tracing::debug!(service = self.service, ?delay, "throttled; waiting");
        }
        Err(Error::Provider(format!(
            "{} keeps asking to slow down; try again later",
            self.service
        )))
    }

    /// Metron's `X-RateLimit-<scope>-Remaining: 0` with its `-Reset` time: hold until
    /// then rather than being refused.
    fn follow_counters(&self, reply: &Reply) {
        for scope in ["burst", "sustained"] {
            let remaining = reply.header(&format!("x-ratelimit-{scope}-remaining"));
            if remaining.map(str::trim) != Some("0") {
                continue;
            }
            let reset = reply
                .header(&format!("x-ratelimit-{scope}-reset"))
                .and_then(|r| r.trim().parse::<u64>().ok());
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let wait = reset.map_or(60, |r| r.saturating_sub(now)).min(24 * 3600);
            self.limiter.hold(Duration::from_secs(wait));
        }
    }

    /// The JSON body of a successful reply.
    pub fn json(&self, reply: &Reply) -> Result<serde_json::Value> {
        if !(200..300).contains(&reply.status) {
            let what = match reply.status {
                401 | 403 => " (check the login or key saved for it)".to_owned(),
                _ => String::new(),
            };
            return Err(Error::Provider(format!(
                "{} answered HTTP {}{what}: {}",
                self.service,
                reply.status,
                self.redact(&http::excerpt(&reply.body, 200))
            )));
        }
        serde_json::from_str(&reply.body)
            .map_err(|e| Error::Provider(format!("{} sent invalid JSON: {e}", self.service)))
    }
}

/// Standard base64 (for HTTP Basic credentials).
pub(crate) fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(TABLE[((n >> shift) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The text of a JSON value (string or number).
pub(crate) fn text(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{LibraryHint, RequestSignal};

    fn request(signals: &[(&str, &str, &str)]) -> TagRequest {
        TagRequest {
            hash: "b3:00".into(),
            path: "x.cbz".into(),
            name: "x.cbz".into(),
            media_type: "application/vnd.comicbook+zip".into(),
            library: LibraryHint::default(),
            signals: signals
                .iter()
                .map(|(source, key, value)| RequestSignal {
                    source: (*source).into(),
                    key: (*key).into(),
                    value: (*value).into(),
                })
                .collect(),
            text: None,
        }
    }

    fn series(id: &str, name: &str, began: i32, end: Option<i32>, publisher: &str) -> Series {
        Series {
            id: id.into(),
            name: name.into(),
            year_began: Some(began),
            year_end: end,
            publisher: Some(publisher.into()),
            kind: None,
        }
    }

    #[test]
    fn queries_prefer_comicinfo_and_never_send_comicinfo_volumes() {
        let req = request(&[
            ("filename", "series", "Batman"),
            ("comicinfo", "series", "Batman"),
            ("filename", "issue", "001"),
            ("comicinfo", "volume", "2016"),
            ("filename", "year", "2016"),
            ("comicinfo", "publisher", "DC Comics"),
        ]);
        let q = query(&req).unwrap();
        assert_eq!(q.number.as_deref(), Some("1"));
        assert_eq!(q.number_key, "issue");
        assert_eq!(q.year, Some(2016));
        assert_eq!(q.publisher.as_deref(), Some("DC Comics"));
        let tpb = query(&request(&[
            ("filename", "series", "Saga"),
            ("filename", "volume", "3"),
        ]))
        .unwrap();
        assert_eq!(
            (tpb.number.as_deref(), tpb.number_key),
            (Some("3"), "volume")
        );
        assert!(query(&request(&[("filename", "issue", "1")])).is_none());
        assert_eq!(issue_number("#000"), Some("0".into()));
        assert_eq!(issue_number("0.5"), Some("0.5".into()));
        assert_eq!(split_year("Batman (2016)"), ("Batman".into(), Some(2016)));
        assert_eq!(
            split_year("Batman (Vol. 2)"),
            ("Batman (Vol. 2)".into(), None)
        );
    }

    #[test]
    fn picking_series() {
        let q = |year: Option<i32>, publisher: Option<&str>| Query {
            series: "Batman".into(),
            number: Some("1".into()),
            number_key: "issue",
            year,
            publisher: publisher.map(Into::into),
        };
        let one = vec![
            series("1", "Batman", 2016, None, "DC Comics"),
            series("2", "Batman Beyond", 1999, None, "DC"),
        ];
        assert_eq!(
            pick(&q(None, None), &one),
            Pick::One {
                index: 0,
                exact: true
            }
        );
        let many = vec![
            series("1", "Batman", 1940, Some(2011), "DC Comics"),
            series("2", "Batman", 2011, Some(2016), "DC Comics"),
            series("3", "Batman", 2016, None, "DC Comics"),
            series("4", "Batman", 2005, Some(2006), "Panini"),
        ];
        assert_eq!(
            pick(&q(None, None), &many),
            Pick::Ambiguous(vec![0, 1, 2, 3])
        );
        assert_eq!(
            pick(&q(Some(2013), None), &many),
            Pick::One {
                index: 1,
                exact: false
            }
        );
        // Both 2011 and 2016 ran in 2016: the newer one.
        assert_eq!(
            pick(&q(Some(2016), None), &many),
            Pick::One {
                index: 2,
                exact: false
            }
        );
        assert_eq!(
            pick(&q(Some(2005), Some("Panini Comics")), &many),
            Pick::One {
                index: 3,
                exact: false
            }
        );
        assert_eq!(
            pick(&q(None, Some("Panini")), &many),
            Pick::One {
                index: 3,
                exact: false
            }
        );
        assert_eq!(
            pick(&q(Some(1900), None), &many),
            Pick::Ambiguous(vec![0, 1, 2, 3])
        );
        assert_eq!(
            pick(&q(None, None), &[series("9", "Robin", 1, None, "DC")]),
            Pick::NoMatch
        );
        // Collected editions for volume numbers.
        let mut tpb = series("5", "Saga", 2012, None, "Image");
        tpb.kind = Some("Trade Paperback".into());
        let mut single = series("6", "Saga", 2012, None, "Image");
        single.kind = Some("Single Issue".into());
        let mut v = q(None, None);
        v.series = "Saga".into();
        v.number_key = "volume";
        assert_eq!(
            pick(&v, &[single.clone(), tpb.clone()]),
            Pick::One {
                index: 1,
                exact: false
            }
        );
        v.number_key = "issue";
        assert_eq!(
            pick(&v, &[single, tpb]),
            Pick::One {
                index: 0,
                exact: false
            }
        );
    }

    #[test]
    fn answers_and_confidence() {
        let req = request(&[]);
        let s = vec![series("3", "Batman", 2016, None, "DC Comics")];
        let q = Query {
            series: "Batman".into(),
            number: Some("1".into()),
            number_key: "issue",
            year: Some(2016),
            publisher: None,
        };
        let mut issue = Issue {
            number: "1".into(),
            year: Some(2016),
            title: Some("I Am Gotham, Part One".into()),
            writer: Some("Tom King".into()),
            ..Issue::default()
        };
        issue.tag("writer", "Tom King");
        issue.tag("characters", "Batman");
        issue.tag("characters", "batman");
        issue.tag("story_arc", "I Am Gotham");
        for n in 0..40 {
            issue.tag("characters", &format!("Extra {n}"));
        }
        let one = Pick::One {
            index: 0,
            exact: true,
        };
        let r = answer(&q, &req, &s, &one, Some(&issue));
        assert_eq!(r.tags[0].value, "DC Comics");
        assert_eq!(r.tags[1].value, "Batman");
        assert_eq!(r.tags[1].parent.as_deref(), Some("DC Comics"));
        assert_eq!(r.tags[1].confidence, 0.9);
        assert_eq!(r.fields["issue"], "1");
        assert_eq!(r.fields["year"], "2016");
        assert_eq!(r.fields["title"], "I Am Gotham, Part One");
        assert_eq!(r.fields["series_year"], "2016");
        // The issue's tags, at the answer's confidence, capped per type.
        let of = |kind: &str| -> Vec<&str> {
            r.tags
                .iter()
                .filter(|t| t.kind == kind)
                .map(|t| t.value.as_str())
                .collect()
        };
        assert_eq!(of("writer"), ["Tom King"]);
        assert_eq!(of("story_arc"), ["I Am Gotham"]);
        assert_eq!(of("characters").len(), 25);
        assert_eq!(of("characters")[0], "Batman");
        assert!(r.tags.iter().all(|t| t.confidence == 0.9));
        assert_eq!(credit_kind("Penciller"), Some("artist"));
        assert_eq!(credit_kind("letterer"), None);

        // The library's own spelling with the year.
        let mut known = request(&[]);
        known
            .library
            .known
            .insert("series".into(), vec!["Batman (2016)".into()]);
        assert_eq!(
            answer(&q, &known, &s, &one, Some(&issue)).tags[1].value,
            "Batman (2016)"
        );

        // A contradicting cover year: low, no issue fields.
        let old = Issue {
            year: Some(1940),
            ..issue.clone()
        };
        let r = answer(&q, &req, &s, &one, Some(&old));
        assert_eq!(r.tags[1].confidence, 0.5);
        assert!(r.fields.is_empty());
        // Nor its tags: it may be another issue.
        assert_eq!(r.tags.len(), 2);
        // Series without the issue.
        assert_eq!(answer(&q, &req, &s, &one, None).tags[1].confidence, 0.6);
        // Ambiguous: the name, the shared publisher, no guess at the volume.
        let two = vec![
            s[0].clone(),
            series("2", "Batman", 2011, Some(2016), "DC Comics"),
        ];
        let r = answer(&q, &req, &two, &Pick::Ambiguous(vec![0, 1]), None);
        assert_eq!(r.tags.len(), 2);
        assert!(r.tags.iter().all(|t| t.confidence == 0.5));
        assert!(r.fields.is_empty());
        assert_eq!(
            answer(&q, &req, &two, &Pick::NoMatch, None),
            TagResponse::default()
        );
    }

    #[test]
    fn base64_encodes() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"user:pa:ss"), "dXNlcjpwYTpzcw==");
    }
}
