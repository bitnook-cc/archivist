//! Blocking HTTP for providers (`ureq` with rustls; no async runtime in core).

use super::secrets;
use crate::{Error, Result};
use std::time::Duration;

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
        .user_agent(format!("Archivist/{}", crate::VERSION));
    if secrets::is_loopback(origin) {
        config = config.proxy(None);
    }
    config.build().into()
}

/// A response: status and body text.
pub(crate) struct Reply {
    pub status: u16,
    pub body: String,
}

fn transport(e: ureq::Error) -> Error {
    Error::Provider(match e {
        ureq::Error::Timeout(_) => "the request timed out".to_owned(),
        other => other.to_string(),
    })
}

fn read(mut response: ureq::http::Response<ureq::Body>) -> Result<Reply> {
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_string()
        .map_err(transport)?;
    Ok(Reply { status, body })
}

pub(crate) fn get(agent: &ureq::Agent, url: &str) -> Result<Reply> {
    read(
        agent
            .get(url)
            .header("Accept", "application/json")
            .call()
            .map_err(transport)?,
    )
}

pub(crate) fn post_json(
    agent: &ureq::Agent,
    url: &str,
    body: &str,
    bearer: Option<&str>,
) -> Result<Reply> {
    let mut request = agent
        .post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json");
    if let Some(key) = bearer {
        request = request.header("Authorization", format!("Bearer {key}"));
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
