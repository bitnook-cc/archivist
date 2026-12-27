//! The built-in LLM provider: any OpenAI-compatible `/v1/chat/completions` endpoint
//! (Ollama, LM Studio, OpenAI, Gemini, OpenRouter, a gateway), or Claude's own Messages
//! API ([`Api`]; plain HTTP, as the official Rust SDK is async only and needs a newer
//! Rust than this crate). The system prompt describes
//! the library and the expected JSON; the user message is the [`TagRequest`] itself
//! (relative path, metadata, optional text, known names). The answer is validated as a
//! [`TagResponse`]; an invalid one is retried once with the validation error, then
//! reported as a provider error.

use super::{config::Parsed, http, secrets, TagProvider, TagRequest, TagResponse, Wants};
use crate::{Error, Result};
use serde_json::{json, Value};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// The Claude API version requests are written for.
const ANTHROPIC_VERSION: &str = "2026-10-21";
/// Room for an answer of Claude's, its thinking included (the field is required there).
const ANTHROPIC_MAX_TOKENS: u32 = 16_000;

/// The request format of an endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Api {
    /// `POST /chat/completions`.
    OpenAi,
    /// `POST /messages`.
    Anthropic,
}

impl Api {
    /// `api = "…"` when given, else what the endpoint's host speaks.
    pub fn of(endpoint: &str, api: Option<&str>) -> Result<Api> {
        match api {
            Some("openai") => Ok(Api::OpenAi),
            Some("anthropic") => Ok(Api::Anthropic),
            Some(other) => Err(Error::Provider(format!(
                "unknown api '{other}' (openai or anthropic)"
            ))),
            None if secrets::origin(endpoint)? == "https://api.anthropic.com" => Ok(Api::Anthropic),
            None => Ok(Api::OpenAi),
        }
    }

    fn path(self) -> &'static str {
        match self {
            Api::OpenAi => "/chat/completions",
            Api::Anthropic => "/messages",
        }
    }

    /// The headers of a request: who is asking, and in which version.
    pub fn headers(self, key: Option<&str>) -> Vec<(&'static str, String)> {
        let mut headers = Vec::new();
        match self {
            Api::OpenAi => {
                if let Some(key) = key {
                    headers.push(("Authorization", format!("Bearer {key}")));
                }
            }
            Api::Anthropic => {
                headers.push(("anthropic-version", ANTHROPIC_VERSION.to_owned()));
                if let Some(key) = key {
                    headers.push(("x-api-key", key.to_owned()));
                }
            }
        }
        headers
    }
}

pub(crate) struct LlmProvider {
    id: String,
    version: String,
    api: Api,
    url: String,
    model: String,
    system: String,
    /// Ask for `response_format: json_object`; switched off when the server refuses it.
    json_mode: AtomicBool,
    /// Send `temperature: 0`, or to Claude `effort: low` (sorting files needs no long
    /// thinking); switched off when the model refuses it (newer ones take no
    /// temperature, older ones no effort).
    tuned: AtomicBool,
    agent: ureq::Agent,
    /// The key saved for this endpoint, if any (never one over plain HTTP to another
    /// computer).
    key: Option<String>,
    media_types: Vec<String>,
    wants: Wants,
}

impl LlmProvider {
    pub fn new(
        id: &str,
        version: String,
        parsed: &Parsed,
        library_kind: &str,
        levels: &[String],
        key: Option<String>,
    ) -> Result<LlmProvider> {
        let endpoint = parsed.endpoint().unwrap_or_default();
        let origin = secrets::origin(&endpoint)?;
        let base = endpoint.trim().trim_end_matches('/');
        let api = Api::of(&endpoint, parsed.def.api.as_deref())?;
        let url = if base.ends_with(api.path()) {
            base.to_owned()
        } else {
            format!("{base}{}", api.path())
        };
        // The request goes exactly to the origin the key was looked up for.
        debug_assert_eq!(secrets::origin(&url)?, origin);
        let template = parsed
            .def
            .prompt
            .clone()
            .unwrap_or_else(|| default_prompt(library_kind).to_owned());
        let system = expand(&template, library_kind, levels);
        Ok(LlmProvider {
            id: id.to_owned(),
            version,
            api,
            url,
            model: parsed.def.model.clone().unwrap_or_default(),
            system,
            // Claude has no such mode: the prompt asks for JSON.
            json_mode: AtomicBool::new(api == Api::OpenAi && parsed.def.json_mode.unwrap_or(true)),
            tuned: AtomicBool::new(true),
            agent: http::agent(&origin, Duration::from_secs(parsed.timeout_secs())),
            key,
            media_types: parsed.def.media_types.clone(),
            wants: super::wants_of(parsed),
        })
    }

    /// The request body for `messages` (user and assistant turns).
    fn body(&self, messages: &[Value], json_mode: bool, tuned: bool) -> Value {
        match self.api {
            Api::OpenAi => {
                let mut all = vec![json!({ "role": "system", "content": self.system })];
                all.extend_from_slice(messages);
                let mut body = json!({
                    "model": self.model,
                    "messages": all,
                    "stream": false,
                });
                if tuned {
                    body["temperature"] = json!(0);
                }
                if json_mode {
                    body["response_format"] = json!({ "type": "json_object" });
                }
                body
            }
            Api::Anthropic => {
                let mut body = json!({
                    "model": self.model,
                    "max_tokens": ANTHROPIC_MAX_TOKENS,
                    "system": self.system,
                    "messages": messages,
                });
                if tuned {
                    body["output_config"] = json!({ "effort": "low" });
                }
                body
            }
        }
    }

    /// One completion; returns the assistant's message text.
    fn complete(&self, messages: &[Value]) -> Result<String> {
        let mut json_mode = self.json_mode.load(Ordering::Relaxed);
        let mut tuned = self.tuned.load(Ordering::Relaxed);
        loop {
            let reply = http::post_json(
                &self.agent,
                &self.url,
                &self.body(messages, json_mode, tuned).to_string(),
                &self.api.headers(self.key.as_deref()),
            )?;
            if reply.status == 400 && (json_mode || tuned) {
                // Optional fields the server or model doesn't know are refused: ask again
                // without the one it names, else without one after the other.
                let named = reply.body.contains("temperature") || reply.body.contains("effort");
                if tuned && (named || !json_mode) {
                    tuned = false;
                } else {
                    json_mode = false;
                }
                tracing::debug!(provider = %self.id, json_mode, tuned, "endpoint refused a field");
                continue;
            }
            if !(200..300).contains(&reply.status) {
                return Err(Error::Provider(format!(
                    "{} answered HTTP {}: {}",
                    self.url,
                    reply.status,
                    http::excerpt(&reply.body, 300)
                )));
            }
            // It works like this: remember it for the next file.
            self.json_mode.store(json_mode, Ordering::Relaxed);
            self.tuned.store(tuned, Ordering::Relaxed);
            let value: Value = serde_json::from_str(&reply.body)
                .map_err(|e| Error::Provider(format!("not a model's response: {e}")))?;
            return self.text_of(&value);
        }
    }

    /// The text of a response.
    fn text_of(&self, value: &Value) -> Result<String> {
        let none = || Error::Provider("the response has no message content".into());
        match self.api {
            Api::OpenAi => value["choices"][0]["message"]["content"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(none),
            Api::Anthropic => {
                match value["stop_reason"].as_str() {
                    Some("refusal") => {
                        return Err(Error::Provider("the model declined to answer".into()))
                    }
                    Some("max_tokens") => {
                        return Err(Error::Provider("the model's answer was cut off".into()))
                    }
                    _ => {}
                }
                // Thinking comes in blocks of its own.
                let text: String = value["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|block| block["type"] == "text")
                    .filter_map(|block| block["text"].as_str())
                    .collect();
                if text.trim().is_empty() {
                    return Err(none());
                }
                Ok(text)
            }
        }
    }
}

/// The JSON object in a model's answer (code fences and chatter around it removed).
fn json_part(content: &str) -> &str {
    let start = content.find('{');
    let end = content.rfind('}');
    match (start, end) {
        (Some(start), Some(end)) if start < end => &content[start..=end],
        _ => content.trim(),
    }
}

impl TagProvider for LlmProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn accepts(&self, media_type: &str) -> bool {
        self.media_types.is_empty() || self.media_types.iter().any(|m| m == media_type)
    }

    fn wants(&self) -> Wants {
        self.wants
    }

    fn is_model(&self) -> bool {
        true
    }

    fn tag(&self, req: &TagRequest) -> Result<TagResponse> {
        let request = serde_json::to_string_pretty(req).expect("request serializes");
        let mut messages = vec![json!({ "role": "user", "content": request })];
        let content = self.complete(&messages)?;
        let error = match TagResponse::from_json(json_part(&content)) {
            Ok(response) => return Ok(response),
            Err(error) => error,
        };
        // One retry, telling the model what was wrong.
        messages.push(json!({ "role": "assistant", "content": content }));
        messages.push(json!({
            "role": "user",
            "content": format!(
                "That answer was invalid: {error}. Reply with only a JSON object of the form \
                 {{\"tags\": [{{\"type\": …, \"value\": …, \"confidence\": 0.0-1.0}}], \"fields\": {{…}}}}."
            ),
        }));
        let content = self.complete(&messages)?;
        TagResponse::from_json(json_part(&content))
            .map_err(|e| Error::Provider(format!("invalid answer after a retry: {e}")))
    }
}

/// `{type}` and `{levels}` in a prompt template.
fn expand(template: &str, kind: &str, levels: &[String]) -> String {
    template
        .replace("{type}", kind)
        .replace("{levels}", &levels.join(", "))
}

fn default_prompt(kind: &str) -> &'static str {
    match kind {
        "comics" => concat_prompt::COMICS,
        "ttrpg" => concat_prompt::TTRPG,
        "books" => concat_prompt::BOOKS,
        "movies" => concat_prompt::MOVIES,
        "tv" => concat_prompt::TV,
        _ => concat_prompt::GENERIC,
    }
}

/// Built-in prompts per library type: the common part plus hints.
mod concat_prompt {
    macro_rules! with_common {
        ($hint:literal) => {
            concat!(
                "You help catalog files in a {type} library. Its folders are organized by: \
{levels}. You get what is known about one file as JSON: its name, its path inside the \
library, metadata extracted from it, maybe some of its text, and under library.known the \
names this library already uses per level.\n\n\
Reply with only a JSON object:\n\
{\"tags\": [{\"type\": \"<level>\", \"value\": \"<name>\", \"parent\": \"<name of the level above, optional>\", \"confidence\": 0.0-1.0}], \"fields\": {\"<field>\": \"<value>\"}}\n\n\
Rules: use the level names ({levels}) as tag types. Reuse a name from library.known \
exactly when it fits, rather than spelling it differently. Only state what the input \
supports; use a lower confidence when you are guessing and leave a level out when you do \
not know it. Never invent ISBNs or years.\n\n",
                $hint
            )
        };
    }
    pub const GENERIC: &str = with_common!("");
    pub const COMICS: &str = with_common!(
        "Comics: publisher is the company (Marvel, DC, Image); series is the series name \
without volume or issue numbers, as comic databases list it. Fields: volume, issue, year, title (story title)."
    );
    pub const TTRPG: &str = with_common!(
        "Tabletop RPGs: system is the game (D&D, Pathfinder), edition its edition (5e, 2e) \
with the system as parent, category the kind of book (Core Rulebook, Adventure, \
Supplement, Setting). Fields: product (the book's title without system and edition), year."
    );
    pub const BOOKS: &str = with_common!(
        "Books: author as \"First Last\", also when the name is in another order; series only when the book belongs to one. Fields: \
title, series_index, year, isbn (only if it appears in the input)."
    );
    pub const MOVIES: &str = with_common!(
        "Movies: movie is the title as movie databases list it, abbreviations written out, with its \
original release year in brackets when you know it, \"Inception (2010)\", \
without resolution, source or release group. Fields: title (without the year), year. Other tag \
types: genre, director, cast."
    );
    pub const TV: &str = with_common!(
        "TV shows: show is the show's name as TV databases list it, abbreviations written out, \
without season or episode; season is \"Season 01\", or \
\"Specials\". Fields: episode_title, episode (its number in the season). Other tag types: genre, network."
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_expand_and_json_is_found() {
        let levels = vec!["publisher".to_owned(), "series".to_owned()];
        let prompt = expand(default_prompt("comics"), "comics", &levels);
        assert!(prompt.contains("organized by: publisher, series"));
        assert!(prompt.contains("Marvel"));
        assert!(expand(default_prompt("custom"), "custom", &levels).contains("custom library"));
        assert_eq!(json_part("```json\n{\"tags\":[]}\n```"), "{\"tags\":[]}");
        assert_eq!(json_part("nothing"), "nothing");
    }
}
