//! The built-in LLM provider: any OpenAI-compatible `/v1/chat/completions` endpoint
//! (Ollama, LM Studio, OpenAI, OpenRouter, a gateway). The system prompt describes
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

pub(crate) struct LlmProvider {
    id: String,
    version: String,
    url: String,
    model: String,
    system: String,
    /// Ask for `response_format: json_object`; switched off when the server refuses it.
    json_mode: AtomicBool,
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
        let url = if base.ends_with("/chat/completions") {
            base.to_owned()
        } else {
            format!("{base}/chat/completions")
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
            url,
            model: parsed.def.model.clone().unwrap_or_default(),
            system,
            json_mode: AtomicBool::new(parsed.def.json_mode.unwrap_or(true)),
            agent: http::agent(&origin, Duration::from_secs(parsed.timeout_secs())),
            key,
            media_types: parsed.def.media_types.clone(),
            wants: super::wants_of(parsed),
        })
    }

    /// One chat completion; returns the assistant's message text.
    fn complete(&self, messages: &[Value]) -> Result<String> {
        loop {
            let json_mode = self.json_mode.load(Ordering::Relaxed);
            let mut body = json!({
                "model": self.model,
                "messages": messages,
                "temperature": 0,
                "stream": false,
            });
            if json_mode {
                body["response_format"] = json!({ "type": "json_object" });
            }
            let reply = http::post_json(
                &self.agent,
                &self.url,
                &body.to_string(),
                self.key.as_deref(),
            )?;
            if reply.status == 400 && json_mode {
                // Servers without JSON mode refuse the field: ask again without it.
                tracing::debug!(provider = %self.id, "endpoint refused response_format");
                self.json_mode.store(false, Ordering::Relaxed);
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
            let value: Value = serde_json::from_str(&reply.body)
                .map_err(|e| Error::Provider(format!("not a chat completion response: {e}")))?;
            return value["choices"][0]["message"]["content"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| Error::Provider("the response has no message content".into()));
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

    fn tag(&self, req: &TagRequest) -> Result<TagResponse> {
        let request = serde_json::to_string_pretty(req).expect("request serializes");
        let mut messages = vec![
            json!({ "role": "system", "content": self.system }),
            json!({ "role": "user", "content": request }),
        ];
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
without volume or issue numbers. Fields: volume, issue, year, title (story title)."
    );
    pub const TTRPG: &str = with_common!(
        "Tabletop RPGs: system is the game (D&D, Pathfinder), edition its edition (5e, 2e) \
with the system as parent, category the kind of book (Core Rulebook, Adventure, \
Supplement, Setting). Fields: product (the book's title without system and edition), year."
    );
    pub const BOOKS: &str = with_common!(
        "Books: author as \"First Last\"; series only when the book belongs to one. Fields: \
title, series_index, year, isbn (only if it appears in the input)."
    );
    pub const MOVIES: &str = with_common!(
        "Movies: movie is the title with its release year in brackets, \"Inception (2010)\", \
without resolution, source or release group. Fields: title (without the year), year. Other tag \
types: genre, director, cast."
    );
    pub const TV: &str = with_common!(
        "TV shows: show is the show's name without season or episode; season is \"Season 01\", or \
\"Specials\". Fields: episode_title. Other tag types: genre, network."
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
