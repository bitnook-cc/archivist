//! The built-in Open Library provider (books): the ISBN from a file's signals is looked
//! up with `GET /api/books?bibkeys=ISBN:<isbn>&format=json&jscmd=details` (no key, no
//! redirect) and gives author, title, series and year. Files without an ISBN are
//! answered with no tags and no request.

use super::{config::Parsed, http, secrets, Tag, TagProvider, TagRequest, TagResponse, Wants};
use crate::{Error, Result};
use serde_json::Value;
use std::time::Duration;

/// What the consent text says Open Library receives (review P7).
pub(crate) const SENDS: &str = "the ISBN of books that have one";

pub(crate) struct OpenLibrary {
    id: String,
    version: String,
    base: String,
    agent: ureq::Agent,
}

impl OpenLibrary {
    pub fn new(id: &str, version: String, parsed: &Parsed) -> Result<OpenLibrary> {
        let endpoint = parsed.endpoint().unwrap_or_default();
        let origin = secrets::origin(&endpoint)?;
        Ok(OpenLibrary {
            id: id.to_owned(),
            // The built-in code is part of the version: bump it when parsing changes.
            version: format!("ol1-{version}"),
            base: endpoint.trim().trim_end_matches('/').to_owned(),
            agent: http::agent(&origin, Duration::from_secs(parsed.timeout_secs())),
        })
    }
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
        true // gated by the ISBN instead
    }

    fn wants(&self) -> Wants {
        Wants::default()
    }

    fn cache_input(&self, req: &TagRequest) -> Option<String> {
        Some(isbn(req).unwrap_or_default())
    }

    fn tag(&self, req: &TagRequest) -> Result<TagResponse> {
        let Some(isbn) = isbn(req) else {
            return Ok(TagResponse::default());
        };
        let url = format!(
            "{}/api/books?bibkeys=ISBN:{isbn}&format=json&jscmd=details",
            self.base
        );
        let reply = http::get(&self.agent, &url)?;
        if !(200..300).contains(&reply.status) {
            return Err(Error::Provider(format!(
                "Open Library answered HTTP {}: {}",
                reply.status,
                http::excerpt(&reply.body, 200)
            )));
        }
        let value: Value = serde_json::from_str(&reply.body)
            .map_err(|e| Error::Provider(format!("Open Library sent invalid JSON: {e}")))?;
        let details = &value[format!("ISBN:{isbn}")]["details"];
        if details.is_null() {
            return Ok(TagResponse::default()); // not in Open Library
        }
        let mut response = parse_details(details);
        response.fields.insert("isbn".into(), isbn);
        response
            .validated()
            .map_err(|e| Error::Provider(format!("Open Library: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
