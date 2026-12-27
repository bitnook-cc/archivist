//! The built-in Open Library provider (books): the ISBN from a file's signals is looked
//! up with `GET /api/books?bibkeys=ISBN:<isbn>&format=json&jscmd=details` (no key, no
//! redirect) and gives author, title, series and year, and the edition's first cover id
//! (`details.covers`). Without an ISBN, or when Open Library has none of that number, the
//! book is searched for by title and author (`GET /search.json`), from its own metadata or
//! as a model named it ([`SOURCE_HINT`]); both have to match. Files with neither are
//! answered with no tags and no request.
//!
//! **Covers** ([`TagProvider::cover`]): for a book whose file has no cover of its own,
//! the run downloads `GET https://covers.openlibrary.org/b/id/<cover id>-L.jpg?default=false`
//! (by id: Open Library rate-limits cover look-ups by ISBN, not by id; `default=false`
//! answers 404 instead of a placeholder). That host redirects to the Internet Archive's
//! storage (`archive.org`, then `ia<n>.us.archive.org`), so up to [`MAX_REDIRECTS`]
//! redirects are followed by hand, each checked: only HTTPS to exactly
//! `covers.openlibrary.org`, `archive.org` or a `*.archive.org` host. Another endpoint
//! (a mirror, a test server) serves covers itself at `<endpoint>/b/id/…` and may
//! redirect only within its own origin. Downloads are at most
//! [`MAX_ONLINE_COVER_BYTES`], must say they are images, and are spaced out by a rate
//! limiter.

use super::{
    config::Parsed,
    http,
    limit::{self, RateLimiter, Window},
    secrets, signal, titles, Tag, TagProvider, TagRequest, TagResponse, Wants, SOURCE_HINT,
};
use crate::{
    extract::{SOURCE_OPF, SOURCE_USER},
    ontology::normalize::normalize_name,
    thumbs::MAX_ONLINE_COVER_BYTES,
    Error, Result,
};
use serde_json::Value;
use std::time::Duration;

/// What the consent text says Open Library receives (review P7); covers are part of
/// the same look-up and send nothing more.
pub(crate) const SENDS: &str = "the ISBN of books that have one, else their title and author (for books without a cover of their own, the cover image is downloaded from Open Library)";

/// The public service, whose covers live on [`COVERS_ORIGIN`].
const PUBLIC_ORIGIN: &str = "https://openlibrary.org";
const COVERS_ORIGIN: &str = "https://covers.openlibrary.org";
/// Redirects followed for one cover (covers → archive.org → its storage host).
pub(crate) const MAX_REDIRECTS: usize = 4;

/// Where covers may come from.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CoverHosts {
    /// The public service: `covers.openlibrary.org` and the Internet Archive.
    Public,
    /// Another endpoint: its own origin only.
    Same(String),
}

impl CoverHosts {
    fn allows(&self, url: &str) -> bool {
        let Ok(origin) = secrets::origin(url) else {
            return false;
        };
        match self {
            CoverHosts::Public => {
                origin == COVERS_ORIGIN
                    || origin == "https://archive.org"
                    || origin
                        .strip_prefix("https://")
                        .is_some_and(|host| host.ends_with(".archive.org") && !host.contains(':'))
            }
            CoverHosts::Same(own) => origin == *own,
        }
    }
}

pub(crate) struct OpenLibrary {
    id: String,
    version: String,
    base: String,
    agent: ureq::Agent,
    /// Where cover downloads start (`https://covers.openlibrary.org`, or the endpoint).
    covers_base: String,
    cover_hosts: CoverHosts,
    cover_agent: ureq::Agent,
    cover_limit: RateLimiter,
    limit: RateLimiter,
}

/// The title and author to search for: as a model named them, else as the user or the
/// file's own metadata does (a PDF's is too often junk).
fn named(req: &TagRequest) -> Option<(String, String)> {
    [SOURCE_HINT, SOURCE_USER, SOURCE_OPF]
        .into_iter()
        .find_map(|source| {
            let get = |key: &str| signal(req, source, key).map(str::to_owned);
            Some((get("title")?, get("author")?))
        })
}

/// Whether two names are one author's: `Pratchett, Terry`, `T. Pratchett`.
fn same_author(a: &str, b: &str) -> bool {
    let words = |name: &str| -> Vec<String> {
        let name = match name.split_once(',') {
            Some((last, first)) => format!("{first} {last}"),
            None => name.to_owned(),
        };
        normalize_name(&name)
            .split_whitespace()
            .map(str::to_owned)
            .collect()
    };
    let (a, b) = (words(a), words(b));
    let (Some(x), Some(y)) = (a.last(), b.last()) else {
        return false;
    };
    x == y && a[0].chars().next() == b[0].chars().next()
}

/// Whether a book listed as `found` is the one called `wanted` (perhaps with a subtitle).
fn same_title(wanted: &str, found: &str) -> bool {
    let main = |title: &str| title.split(':').next().unwrap_or(title).trim().to_owned();
    titles::alike(wanted, found)
        || (wanted.contains(':') != found.contains(':')
            && titles::alike(&main(wanted), &main(found)))
}

/// The first of a search's results that is `title` by `author`.
fn from_search(list: &Value, title: &str, author: &str) -> TagResponse {
    let mut response = TagResponse::default();
    let found = list["docs"].as_array().into_iter().flatten().find_map(|d| {
        let name = d["title"].as_str().filter(|t| same_title(title, t))?;
        let by = d["author_name"]
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .find(|a| same_author(author, a))?;
        Some((d, name, by))
    });
    let Some((book, name, by)) = found else {
        return response;
    };
    response.tags.push(Tag {
        kind: "author".into(),
        value: by.to_owned(),
        parent: None,
        confidence: 0.8,
    });
    response.fields.insert("title".into(), name.to_owned());
    if let Some(year) = book["first_publish_year"].as_i64() {
        response.fields.insert("year".into(), year.to_string());
    }
    response.cover = book["cover_i"]
        .as_i64()
        .filter(|id| *id > 0)
        .map(|id| id.to_string());
    response
}

impl OpenLibrary {
    pub fn new(id: &str, version: String, parsed: &Parsed) -> Result<OpenLibrary> {
        let endpoint = parsed.endpoint().unwrap_or_default();
        let origin = secrets::origin(&endpoint)?;
        let base = endpoint.trim().trim_end_matches('/').to_owned();
        let timeout = Duration::from_secs(parsed.timeout_secs());
        let (covers_base, cover_hosts) = if origin == PUBLIC_ORIGIN {
            (COVERS_ORIGIN.to_owned(), CoverHosts::Public)
        } else {
            (base.clone(), CoverHosts::Same(origin.clone()))
        };
        let cover_limit = if secrets::is_loopback(&origin) {
            RateLimiter::unlimited()
        } else {
            // Covers by id are not rate-limited by Open Library; be gentle anyway.
            RateLimiter::new(
                vec![Window {
                    limit: 100,
                    per: Duration::from_secs(60),
                }],
                Duration::from_millis(250),
                Duration::from_secs(120),
            )
        };
        Ok(OpenLibrary {
            id: id.to_owned(),
            // The built-in code is part of the version: bump it when parsing changes.
            // 2: answers carry the cover id.
            version: format!("ol2-{version}"),
            agent: http::agent(&origin, timeout),
            cover_agent: http::agent(&secrets::origin(&covers_base)?, timeout),
            base,
            covers_base,
            cover_hosts,
            cover_limit,
            limit: if secrets::is_loopback(&origin) {
                RateLimiter::unlimited()
            } else {
                // One request a second for programs that give no contact address.
                RateLimiter::new(
                    vec![Window {
                        limit: 60,
                        per: Duration::from_secs(60),
                    }],
                    Duration::from_secs(1),
                    Duration::from_secs(120),
                )
            },
        })
    }

    fn get(&self, url: &str) -> Result<Value> {
        self.limit.acquire().map_err(|wait| {
            Error::Provider(format!(
                "Open Library's request limit is used up for now; try again in {}",
                limit::human(wait)
            ))
        })?;
        let reply = http::get(&self.agent, url)?;
        if !(200..300).contains(&reply.status) {
            if reply.status == 429 {
                self.limit
                    .hold(reply.retry_after().unwrap_or(Duration::from_secs(60)));
            }
            return Err(Error::Provider(format!(
                "Open Library answered HTTP {}: {}",
                reply.status,
                http::excerpt(&reply.body, 200)
            )));
        }
        serde_json::from_str(&reply.body)
            .map_err(|e| Error::Provider(format!("Open Library sent invalid JSON: {e}")))
    }

    fn by_isbn(&self, isbn: String) -> Result<TagResponse> {
        let url = format!(
            "{}/api/books?bibkeys=ISBN:{isbn}&format=json&jscmd=details",
            self.base
        );
        let value = self.get(&url)?;
        let details = &value[format!("ISBN:{isbn}")]["details"];
        if details.is_null() {
            return Ok(TagResponse::default()); // not in Open Library
        }
        let mut response = parse_details(details);
        response.fields.insert("isbn".into(), isbn);
        response.cover = cover_id(details);
        Ok(response)
    }

    fn by_name(&self, title: &str, author: &str) -> Result<TagResponse> {
        let list = self.get(&format!(
            "{}/search.json?title={}&author={}&fields=key,title,author_name,first_publish_year,cover_i&limit=10",
            self.base,
            http::encode(title),
            http::encode(author)
        ))?;
        Ok(from_search(&list, title, author))
    }

    /// Download one image, following allowed redirects. `Ok(None)`: none (404).
    fn download(&self, start: &str) -> Result<Option<Vec<u8>>> {
        let mut url = start.to_owned();
        for _ in 0..=MAX_REDIRECTS {
            if let Err(wait) = self.cover_limit.acquire() {
                return Err(Error::Provider(format!(
                    "Open Library's cover limit is used up for now; try again in {}",
                    limit::human(wait)
                )));
            }
            let reply =
                http::get_bytes(&self.cover_agent, &url, "image/*", MAX_ONLINE_COVER_BYTES)?;
            match reply.status {
                200..=299 => {
                    let kind = reply.header("content-type").unwrap_or("image/");
                    if !kind.trim().to_ascii_lowercase().starts_with("image/") {
                        return Err(Error::Provider(format!(
                            "Open Library sent {} instead of a cover image",
                            super::config::printable(kind)
                        )));
                    }
                    return Ok(Some(reply.body));
                }
                301 | 302 | 303 | 307 | 308 => {
                    let location = reply.header("location").unwrap_or_default();
                    let next = resolve(&url, location).ok_or_else(|| {
                        Error::Provider("Open Library sent an unusable cover redirect".into())
                    })?;
                    if !self.cover_hosts.allows(&next) {
                        return Err(Error::Provider(format!(
                            "Open Library redirected a cover to {}, which is not an Open Library or Internet Archive address",
                            super::config::printable(
                                &secrets::origin(&next).unwrap_or_else(|_| "another site".into())
                            )
                        )));
                    }
                    url = next;
                }
                404 | 410 => return Ok(None),
                429 => {
                    let wait = http::Reply {
                        status: reply.status,
                        body: String::new(),
                        headers: reply.headers,
                    }
                    .retry_after()
                    .unwrap_or(Duration::from_secs(60));
                    self.cover_limit.hold(wait);
                    return Err(Error::Provider(format!(
                        "Open Library asked to wait before more covers; try again in {}",
                        limit::human(wait)
                    )));
                }
                status => {
                    return Err(Error::Provider(format!(
                        "Open Library answered HTTP {status} for a cover"
                    )))
                }
            }
        }
        Err(Error::Provider(
            "Open Library redirected a cover too many times".into(),
        ))
    }
}

/// `location` (absolute, or a path on `current`'s origin) as an absolute URL.
fn resolve(current: &str, location: &str) -> Option<String> {
    let location = location.trim();
    let lower = location.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        Some(location.to_owned())
    } else if location.starts_with('/') && !location.starts_with("//") {
        Some(format!("{}{location}", secrets::origin(current).ok()?))
    } else {
        None
    }
}

/// The edition's first cover id (`details.covers`; `-1` means none).
fn cover_id(details: &Value) -> Option<String> {
    details["covers"]
        .as_array()?
        .iter()
        .filter_map(Value::as_i64)
        .find(|id| *id > 0)
        .map(|id| id.to_string())
}

/// The ISBN (10 or 13 characters, digits and a final X) in a request's signals.
fn isbn(req: &TagRequest) -> Option<String> {
    req.signals
        .iter()
        .filter(|s| s.key == "isbn")
        .find_map(|s| {
            let clean: String = s
                .value
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == 'X' || *c == 'x')
                .map(|c| c.to_ascii_uppercase())
                .collect();
            let valid = matches!(clean.len(), 10 | 13)
                && clean[..clean.len() - 1].chars().all(|c| c.is_ascii_digit());
            valid.then_some(clean)
        })
}

/// `Discworld -- 8`, `Discworld (8)`, `Discworld ; no. 8` → (`Discworld`, `8`).
fn split_series(text: &str) -> (String, Option<String>) {
    let cut = text
        .find(" -- ")
        .or_else(|| text.find(';'))
        .or_else(|| text.find('('))
        .or_else(|| text.find('#'))
        .or_else(|| text.find(", no"))
        .or_else(|| text.find(", vol"));
    let (name, rest) = match cut {
        Some(i) => (&text[..i], &text[i..]),
        None => (text, ""),
    };
    let number: String = rest
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let name = name.trim().trim_end_matches([',', '.', ':']).trim();
    let name = name
        .strip_suffix(" series")
        .or_else(|| name.strip_suffix(" Series"))
        .unwrap_or(name);
    (name.to_owned(), (!number.is_empty()).then_some(number))
}

fn year_of(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    (0..bytes.len().saturating_sub(3)).find_map(|i| {
        let chunk = &text.get(i..i + 4)?;
        let boundary_before = i == 0 || !bytes[i - 1].is_ascii_digit();
        let boundary_after = bytes.get(i + 4).is_none_or(|b| !b.is_ascii_digit());
        (chunk.chars().all(|c| c.is_ascii_digit())
            && boundary_before
            && boundary_after
            && (chunk.starts_with("1") || chunk.starts_with("20")))
        .then(|| (*chunk).to_owned())
    })
}

/// Tags from one `details` object.
pub(crate) fn parse_details(details: &Value) -> TagResponse {
    let mut response = TagResponse::default();
    let text = |v: &Value| {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let authors: Vec<String> = details["authors"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| text(&x["name"])).collect())
        .unwrap_or_default();
    let author = authors
        .first()
        .cloned()
        .or_else(|| text(&details["by_statement"]).map(|s| s.trim_end_matches('.').to_owned()));
    if let Some(author) = author {
        response.tags.push(Tag {
            kind: "author".into(),
            value: author,
            parent: None,
            confidence: 0.85,
        });
    }
    if let Some(series) = details["series"]
        .as_array()
        .and_then(|s| s.first())
        .and_then(text)
    {
        let (name, index) = split_series(&series);
        if !name.is_empty() {
            response.tags.push(Tag {
                kind: "series".into(),
                value: name,
                parent: response.tags.first().map(|t| t.value.clone()),
                confidence: 0.8,
            });
            if let Some(index) = index {
                response.fields.insert("series_index".into(), index);
            }
        }
    }
    if let Some(title) = text(&details["title"]) {
        let full = match text(&details["subtitle"]) {
            Some(subtitle) => format!("{title}: {subtitle}"),
            None => title,
        };
        response.fields.insert("title".into(), full);
    }
    if let Some(year) = details["publish_date"].as_str().and_then(year_of) {
        response.fields.insert("year".into(), year);
    }
    if let Some(publisher) = details["publishers"]
        .as_array()
        .and_then(|p| p.first())
        .and_then(|p| text(p).or_else(|| text(&p["name"])))
    {
        response.fields.insert("publisher".into(), publisher);
    }
    response
}

impl TagProvider for OpenLibrary {
    fn id(&self) -> &str {
        &self.id
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn accepts(&self, _media_type: &str) -> bool {
        true // gated by the ISBN, or title and author, instead
    }

    fn wants(&self) -> Wants {
        Wants::default()
    }

    fn cache_input(&self, req: &TagRequest) -> Option<String> {
        let isbn = isbn(req).unwrap_or_default();
        Some(match named(req) {
            Some((title, author)) => format!("{isbn}\0{title}\0{author}"),
            None => isbn,
        })
    }

    fn identifies(&self, levels: &[String]) -> bool {
        levels.iter().any(|l| l == "author")
    }

    fn fetches_covers(&self) -> bool {
        true
    }

    fn cover(&self, id: &str) -> Result<Option<Vec<u8>>> {
        if id.is_empty() || id.len() > 12 || !id.chars().all(|c| c.is_ascii_digit()) {
            return Ok(None);
        }
        self.download(&format!(
            "{}/b/id/{id}-L.jpg?default=false",
            self.covers_base
        ))
    }

    fn tag(&self, req: &TagRequest) -> Result<TagResponse> {
        // A model names a book the number didn't lead to.
        let isbn = isbn(req).filter(|_| signal(req, SOURCE_HINT, "title").is_none());
        let mut response = match isbn {
            Some(isbn) => self.by_isbn(isbn)?,
            None => TagResponse::default(),
        };
        if response.tags.is_empty() && response.fields.is_empty() {
            if let Some((title, author)) = named(req) {
                response = self.by_name(&title, &author)?;
            }
        }
        response
            .validated()
            .map_err(|e| Error::Provider(format!("Open Library: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_result_needs_the_title_and_the_author() {
        let list = serde_json::json!({ "docs": [
            { "title": "Mort", "author_name": ["Somebody Else"], "cover_i": 1 },
            { "title": "Mort: A Discworld Novel", "author_name": ["Terry Pratchett"],
              "first_publish_year": 1987, "cover_i": 42 },
        ]});
        let found = from_search(&list, "Mort", "Pratchett, Terry");
        assert_eq!(found.tags[0].value, "Terry Pratchett");
        assert_eq!(found.fields["year"], "1987");
        assert_eq!(found.cover.as_deref(), Some("42"));
        assert!(from_search(&list, "Mort", "Stephen King").tags.is_empty());
        assert!(from_search(&list, "Morte", "Terry Pratchett")
            .tags
            .is_empty());
        assert!(same_author("T. Pratchett", "Terry Pratchett"));
        assert!(!same_author("", "Terry Pratchett"));
    }

    #[test]
    fn series_and_years_are_parsed() {
        assert_eq!(
            split_series("Discworld -- 8"),
            ("Discworld".into(), Some("8".into()))
        );
        assert_eq!(
            split_series("Discworld (8)"),
            ("Discworld".into(), Some("8".into()))
        );
        assert_eq!(split_series("Discworld series"), ("Discworld".into(), None));
        assert_eq!(year_of("March 1989").as_deref(), Some("1989"));
        assert_eq!(year_of("12345"), None);
        assert_eq!(year_of("n.d."), None);
    }

    #[test]
    fn cover_ids_hosts_and_redirects() {
        let details: Value = serde_json::from_str(r#"{"covers":[-1, 11204800, 5]}"#).unwrap();
        assert_eq!(cover_id(&details).as_deref(), Some("11204800"));
        assert_eq!(cover_id(&serde_json::json!({"covers": [-1]})), None);
        assert_eq!(cover_id(&serde_json::json!({})), None);

        let public = CoverHosts::Public;
        assert!(public.allows("https://covers.openlibrary.org/b/id/1-L.jpg"));
        assert!(public.allows("https://archive.org/download/x/y.zip/1-L.jpg"));
        assert!(public.allows("https://ia800505.us.archive.org/view_archive.php?a=1"));
        assert!(
            !public.allows("http://archive.org/download/x"),
            "not over plain HTTP"
        );
        assert!(!public.allows("https://openlibrary.org.evil.net/x"));
        assert!(!public.allows("https://evilarchive.org/x"));
        assert!(!public.allows("https://ia1.us.archive.org:8443/x"));
        assert!(!public.allows("https://example.com/x"));
        let same = CoverHosts::Same("http://127.0.0.1:5000".into());
        assert!(same.allows("http://127.0.0.1:5000/b/id/1-L.jpg"));
        assert!(!same.allows("http://127.0.0.1:5001/b/id/1-L.jpg"));
        assert!(!same.allows("https://archive.org/x"));

        assert_eq!(
            resolve("https://covers.openlibrary.org/b/id/1-L.jpg", "/b/x").as_deref(),
            Some("https://covers.openlibrary.org/b/x")
        );
        assert_eq!(
            resolve("https://a.example/x", "https://archive.org/y").as_deref(),
            Some("https://archive.org/y")
        );
        assert_eq!(resolve("https://a.example/x", "//evil.net/y"), None);
        assert_eq!(resolve("https://a.example/x", "y"), None);
    }

    #[test]
    fn details_become_tags() {
        let details: Value = serde_json::from_str(
            r#"{"title":"Guards! Guards!","authors":[{"key":"/authors/OL1A","name":"Terry Pratchett"}],
                "series":["Discworld -- 8"],"publish_date":"1989","publishers":["Gollancz"]}"#,
        )
        .unwrap();
        let r = parse_details(&details);
        assert_eq!(r.tags[0].value, "Terry Pratchett");
        assert_eq!(r.tags[1].value, "Discworld");
        assert_eq!(r.fields["series_index"], "8");
        assert_eq!(r.fields["year"], "1989");
        assert_eq!(r.fields["title"], "Guards! Guards!");
        assert_eq!(r.fields["publisher"], "Gollancz");
    }
}
