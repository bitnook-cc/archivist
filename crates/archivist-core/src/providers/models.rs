//! The well-known AI services ("OpenAI", "Claude", "Ollama on this computer", …): their
//! address, and which models an account can use there.
//!
//! The app names a [`Service`], never a URL: with a typed address, asking for a list of
//! models would be a request to anywhere before anything was allowed.

use super::{http, llm, secrets, SecretStore};
use crate::{Error, Result};
use serde_json::Value;
use std::time::Duration;

/// A service with a fixed address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    OpenAi,
    Claude,
    Gemini,
    OpenRouter,
    /// On this computer, at its default port.
    Ollama,
    /// On this computer, at its default port.
    LmStudio,
}

impl Service {
    pub const ALL: [Service; 6] = [
        Service::OpenAi,
        Service::Claude,
        Service::Gemini,
        Service::OpenRouter,
        Service::Ollama,
        Service::LmStudio,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Service::OpenAi => "openai",
            Service::Claude => "claude",
            Service::Gemini => "gemini",
            Service::OpenRouter => "openrouter",
            Service::Ollama => "ollama",
            Service::LmStudio => "lmstudio",
        }
    }

    pub fn from_id(id: &str) -> Option<Service> {
        Service::ALL.into_iter().find(|s| s.id() == id)
    }

    /// Its plain name.
    pub fn name(self) -> &'static str {
        match self {
            Service::OpenAi => "OpenAI",
            Service::Claude => "Claude",
            Service::Gemini => "Gemini",
            Service::OpenRouter => "OpenRouter",
            Service::Ollama => "Ollama",
            Service::LmStudio => "LM Studio",
        }
    }

    /// The `endpoint` of an `llm` provider for it.
    pub fn endpoint(self) -> &'static str {
        match self {
            Service::OpenAi => "https://api.openai.com/v1",
            Service::Claude => "https://api.anthropic.com/v1",
            Service::Gemini => "https://generativelanguage.googleapis.com/v1beta/openai",
            Service::OpenRouter => "https://openrouter.ai/api/v1",
            Service::Ollama => "http://localhost:11434/v1",
            Service::LmStudio => "http://localhost:1234/v1",
        }
    }

    /// It runs on this computer (and needs no key).
    pub fn local(self) -> bool {
        matches!(self, Service::Ollama | Service::LmStudio)
    }
}

/// A model a service offers.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Model {
    /// What requests call it (`model = "…"`).
    pub id: String,
    /// Its plain name, when the service gives one.
    pub name: Option<String>,
}

/// Why there is no list of models.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelsError {
    /// Nobody answered (offline, or the program isn't running).
    Unreachable(String),
    /// The key is missing or wrong.
    KeyRefused,
    Other(String),
}

/// The models of `service`, for `key` or (when `None`) the key saved for it. Sends
/// nothing but the key, and that only to the service's own address.
pub fn service_models(
    service: Service,
    key: Option<&str>,
    secrets: &dyn SecretStore,
) -> std::result::Result<Vec<Model>, ModelsError> {
    let endpoint = service.endpoint();
    let saved = match key {
        Some(key) => Some(key.to_owned()),
        None => {
            secrets::key_for(secrets, endpoint).map_err(|e| ModelsError::Other(e.to_string()))?
        }
    };
    models_at(endpoint, saved.as_deref())
}

fn models_at(endpoint: &str, key: Option<&str>) -> std::result::Result<Vec<Model>, ModelsError> {
    let other = |e: Error| ModelsError::Other(e.to_string());
    let api = llm::Api::of(endpoint, None).map_err(other)?;
    let origin = secrets::origin(endpoint).map_err(other)?;
    let mut url = format!("{}/models", endpoint.trim_end_matches('/'));
    if api == llm::Api::Anthropic {
        url.push_str("?limit=1000");
    }
    let agent = http::agent(&origin, Duration::from_secs(20));
    let reply = http::get_headers(&agent, &url, &api.headers(key))
        .map_err(|e| ModelsError::Unreachable(e.to_string()))?;
    let body = reply.body.to_ascii_lowercase();
    match reply.status {
        200..=299 => parse(&reply.body).map_err(other),
        401 | 403 => Err(ModelsError::KeyRefused),
        // Gemini's answer to a wrong key.
        400 if body.contains("api key") || body.contains("api_key") => Err(ModelsError::KeyRefused),
        status => Err(ModelsError::Other(format!(
            "HTTP {status}: {}",
            http::excerpt(&reply.body, 200)
        ))),
    }
}

/// Parts of the names of models that don't answer in text (pictures, speech, search
/// vectors, …): the lists of OpenAI, Gemini and LM Studio contain them.
const NOT_TEXT: &[&str] = &[
    "embed",
    "whisper",
    "tts",
    "transcribe",
    "audio",
    "realtime",
    "-live",
    "dall-e",
    "image",
    "imagen",
    "sora",
    "veo-",
    "gemini-omni",
    "lyria",
    "moderation",
    "babbage",
    "davinci",
    "robotics",
];

/// The longest list sorted by age; longer ones (OpenRouter's) are easier to find
/// something in by name.
const NEWEST_FIRST_MAX: usize = 100;

fn parse(body: &str) -> Result<Vec<Model>> {
    let value: Value = serde_json::from_str(body)
        .map_err(|e| Error::Provider(format!("not a list of models: {e}")))?;
    let list = value["data"]
        .as_array()
        .ok_or_else(|| Error::Provider("not a list of models".into()))?;
    let mut models: Vec<(i64, Model)> = list
        .iter()
        .filter_map(|m| {
            let id = m["id"].as_str()?;
            // Gemini lists `models/gemini-…` and takes the name without it.
            let id = id.strip_prefix("models/").unwrap_or(id).trim();
            let lower = id.to_ascii_lowercase();
            if id.is_empty() || NOT_TEXT.iter().any(|part| lower.contains(part)) {
                return None;
            }
            let name = m["display_name"].as_str().or_else(|| m["name"].as_str());
            Some((
                m["created"].as_i64().unwrap_or(0),
                Model {
                    id: id.to_owned(),
                    name: name.map(str::to_owned).filter(|n| n != id),
                },
            ))
        })
        .collect();
    if models.len() > NEWEST_FIRST_MAX {
        models.sort_by(|a, b| a.1.id.cmp(&b.1.id));
    } else {
        // Stable: Claude's list is newest first already and has no `created`.
        models.sort_by_key(|(created, _)| std::cmp::Reverse(*created));
    }
    Ok(models.into_iter().map(|(_, m)| m).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };

    /// Answers one request with `status` and `body`; returns its address and what it got.
    fn once(status: u16, body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let got = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                assert!(reader.read_line(&mut head).unwrap() > 0);
            }
            write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            head.to_ascii_lowercase()
        });
        (origin, got)
    }

    #[test]
    fn services_have_safe_addresses() {
        for service in Service::ALL {
            assert_eq!(Service::from_id(service.id()), Some(service));
            assert!(secrets::may_send_key(service.endpoint()).unwrap());
            assert_eq!(secrets::is_loopback(service.endpoint()), service.local());
            assert_eq!(
                secrets::key_scope(service.endpoint()).unwrap(),
                service.endpoint()
            );
        }
        assert_eq!(Service::from_id("https://example.com"), None);
    }

    #[test]
    fn lists_keep_text_models_newest_first() {
        let ids = |body: &str| -> Vec<String> {
            parse(body).unwrap().into_iter().map(|m| m.id).collect()
        };
        assert_eq!(
            ids(
                r#"{"data":[{"id":"old","created":1},{"id":"text-embedding-3","created":9},{"id":"new","created":5},{"id":"gpt-image-2","created":8}]}"#
            ),
            ["new", "old"]
        );
        assert_eq!(
            ids(r#"{"data":[{"id":"models/gemini-x"},{"id":"models/gemini-embedding-2"}]}"#),
            ["gemini-x"]
        );
        let claude =
            parse(r#"{"data":[{"id":"claude-b","display_name":"Claude B"},{"id":"claude-a"}]}"#)
                .unwrap();
        assert_eq!(claude[0].id, "claude-b");
        assert_eq!(claude[0].name.as_deref(), Some("Claude B"));
        assert_eq!(claude[1].name, None);
        assert!(parse("{}").is_err());
    }

    #[test]
    fn a_key_goes_along_and_a_refused_one_is_told_apart() {
        let (origin, got) = once(200, r#"{"data":[{"id":"m"}]}"#);
        assert_eq!(
            models_at(&format!("{origin}/v1"), Some("k-1"))
                .unwrap()
                .len(),
            1
        );
        let head = got.join().unwrap();
        assert!(head.starts_with("get /v1/models "), "{head}");
        assert!(head.contains("authorization: bearer k-1"), "{head}");

        let (origin, _) = once(401, "{}");
        assert_eq!(models_at(&origin, None), Err(ModelsError::KeyRefused));
        let (origin, _) = once(
            400,
            r#"{"error":{"message":"Please pass a valid API key"}}"#,
        );
        assert_eq!(models_at(&origin, None), Err(ModelsError::KeyRefused));
        let (origin, _) = once(500, "oops");
        assert!(matches!(
            models_at(&origin, None),
            Err(ModelsError::Other(e)) if e.contains("500")
        ));
        // Nobody listens there any more.
        assert!(matches!(
            models_at(&origin, None),
            Err(ModelsError::Unreachable(_))
        ));
    }
}
