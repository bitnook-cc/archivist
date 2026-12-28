//! Blocking HTTP for providers (`ureq` with rustls; no async runtime in core).

use super::secrets;
use crate::{Error, Result};
use std::time::Duration;

/// Longest `Retry-After` honoured (a day).
pub(crate) const MAX_RETRY_AFTER_SECS: u64 = 24 * 60 * 60;

/// Largest response body read from a provider.
pub(crate) const MAX_BODY: u64 = 4 * 1024 * 1024;

/// An agent for one provider: global timeout, **no redirects** (a redirect could carry
/// a request, and its key, to another origin), status codes returned rather than
/// raised, and no proxy for this machine's own endpoints.
pub(crate) fn agent(origin: &str, timeout: Duration) -> ureq::Agent {
    let mut config = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent(user_agent());
    if secrets::is_loopback(origin) {
        config = config.proxy(None);
    }
    config.build().into()
}

/// `Archivist/<version> (+https://github.com/bitnook-cc/archivist)`: who is asking, as
/// the comic databases ask clients to say.
pub(crate) fn user_agent() -> String {
    format!(
        "Archivist/{} (+https://github.com/bitnook-cc/archivist)",
        crate::VERSION
    )
}

/// A response: status, the headers rate limiting needs, and body text.
pub(crate) struct Reply {
    pub status: u16,
    pub body: String,
    /// Response headers (names lowercase).
    pub headers: Vec<(String, String)>,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// `Retry-After` in seconds (an HTTP date counts as a minute), at most a day
    /// (review P9: a huge value must not overflow a deadline).
    pub fn retry_after(&self) -> Option<Duration> {
        let value = self.header("retry-after")?.trim();
        Some(match value.parse::<u64>() {
            Ok(secs) => Duration::from_secs(secs.min(MAX_RETRY_AFTER_SECS)),
            Err(_) => Duration::from_secs(60),
        })
    }
}

fn transport(e: ureq::Error) -> Error {
    Error::Provider(match e {
        ureq::Error::Timeout(_) => "the request timed out".to_owned(),
        other => other.to_string(),
    })
}

fn read(mut response: ureq::http::Response<ureq::Body>) -> Result<Reply> {
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            Some((
                name.as_str().to_ascii_lowercase(),
                value.to_str().ok()?.to_owned(),
            ))
        })
        .collect();
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_string()
        .map_err(transport)?;
    Ok(Reply {
        status,
        body,
        headers,
    })
}

/// A response with a binary body (images).
pub(crate) struct BytesReply {
    pub status: u16,
    pub body: Vec<u8>,
    /// Response headers (names lowercase).
    pub headers: Vec<(String, String)>,
}

impl BytesReply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// `GET url` for a binary body of at most `max` bytes (a larger one is an error, and
/// is not read further). Redirects are returned, not followed (see [`agent`]).
pub(crate) fn get_bytes(
    agent: &ureq::Agent,
    url: &str,
    accept: &str,
    max: u64,
) -> Result<BytesReply> {
    let mut response = agent
        .get(url)
        .header("Accept", accept)
        .call()
        .map_err(transport)?;
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            Some((
                name.as_str().to_ascii_lowercase(),
                value.to_str().ok()?.to_owned(),
            ))
        })
        .collect();
    let body = if (200..300).contains(&status) {
        response
            .body_mut()
            .with_config()
            .limit(max)
            .read_to_vec()
            .map_err(|e| match e {
                ureq::Error::BodyExceedsLimit(_) => Error::Provider(format!(
                    "the download is larger than {} MB",
                    max / (1024 * 1024)
                )),
                other => transport(other),
            })?
    } else {
        Vec::new()
    };
    Ok(BytesReply {
        status,
        body,
        headers,
    })
}

pub(crate) fn get(agent: &ureq::Agent, url: &str) -> Result<Reply> {
    get_with(agent, url, None)
}

/// `GET url` with these headers besides `Accept`.
pub(crate) fn get_headers(
    agent: &ureq::Agent,
    url: &str,
    headers: &[(&str, String)],
) -> Result<Reply> {
    let mut request = agent.get(url).header("Accept", "application/json");
    for (name, value) in headers {
        request = request.header(*name, value);
    }
    read(request.call().map_err(transport)?)
}

/// `GET url`, with an `Authorization` header when given.
pub(crate) fn get_with(
    agent: &ureq::Agent,
    url: &str,
    authorization: Option<&str>,
) -> Result<Reply> {
    let headers: Vec<_> = authorization
        .map(|value| ("Authorization", value.to_owned()))
        .into_iter()
        .collect();
    get_headers(agent, url, &headers)
}

/// `text` percent-encoded for a URL query value (RFC 3986 unreserved characters kept).
pub(crate) fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub(crate) fn post_json(
    agent: &ureq::Agent,
    url: &str,
    body: &str,
    headers: &[(&str, String)],
) -> Result<Reply> {
    let mut request = agent
        .post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json");
    for (name, value) in headers {
        request = request.header(*name, value);
    }
    read(request.send(body).map_err(transport)?)
}

/// The first `max` characters of `text`, on one line.
pub(crate) fn excerpt(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max {
        format!("{}…", flat.chars().take(max).collect::<String>())
    } else {
        flat
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_values_are_encoded() {
        assert_eq!(encode("Spider-Man 2099"), "Spider-Man%202099");
        assert_eq!(encode("a&b=c/d?é"), "a%26b%3Dc%2Fd%3F%C3%A9");
        assert!(user_agent().starts_with("Archivist/"));
        assert!(user_agent().ends_with("(+https://github.com/bitnook-cc/archivist)"));
    }

    /// Review P9: a huge `Retry-After` is clamped (it used to overflow a deadline).
    #[test]
    fn retry_after_is_clamped() {
        let reply = Reply {
            status: 429,
            body: String::new(),
            headers: vec![("retry-after".into(), u64::MAX.to_string())],
        };
        assert_eq!(
            reply.retry_after(),
            Some(Duration::from_secs(MAX_RETRY_AFTER_SECS))
        );
    }
}
