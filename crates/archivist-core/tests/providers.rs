//! Tag providers (design §7, milestone M7; review D1): consent per machine, command,
//! LLM and Open Library providers against fakes, the cache, and provider tags ending
//! up as reviewable suggestions with capped confidence.

use archivist_core::{
    providers::{self, Approvals, MemorySecrets, SecretStore},
    Library, NoProgress, PlanScope, ProviderEnv, ProviderReport, ProviderScope, HIGH_CONFIDENCE,
};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc, Mutex},
};
use tempfile::TempDir;

const FAKE: &str = env!("CARGO_BIN_EXE_archivist-fake-provider");

struct Fixture {
    dir: TempDir,
    /// Outside the library: approvals file and the fake provider's state.
    state: TempDir,
    library: Library,
    env: ProviderEnv,
    secrets: Arc<MemorySecrets>,
}

fn fixture(kind: &str, files: &[(&str, Vec<u8>)]) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    for (rel, content) in files {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    let mut library = Library::create(dir.path(), "Test", kind).unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let secrets = Arc::new(MemorySecrets::new());
    let env = ProviderEnv::new(
        Approvals::at(state.path().join("approvals.json")),
        secrets.clone(),
    );
    Fixture {
        dir,
        state,
        library,
        env,
        secrets,
    }
}

impl Fixture {
    fn toml_path(&self) -> PathBuf {
        self.dir.path().join(".archivist").join("library.toml")
    }

    /// Replace the `[providers]` part of `library.toml`.
    fn set_providers(&self, text: &str) {
        let path = self.toml_path();
        let current = fs::read_to_string(&path).unwrap();
        let base = match current.find("\n[providers]") {
            Some(i) => current[..i].to_owned(),
            None => current,
        };
        fs::write(&path, format!("{base}\n[providers]\n{text}")).unwrap();
    }

    fn info(&self, id: &str) -> providers::ProviderInfo {
        providers::configured_in(&self.library, &self.env)
            .unwrap()
            .into_iter()
            .find(|i| i.id == id)
            .unwrap()
    }

    fn approve(&self, id: &str) {
        let hash = self.info(id).config_hash;
        providers::approve_in(&self.library, &self.env, id, &hash).unwrap();
    }

    fn run(&mut self) -> ProviderReport {
        self.library
            .providers_run_with(
                &self.env,
                &ProviderScope::Inbox,
                &NoProgress,
                &AtomicBool::new(false),
            )
            .unwrap()
    }

    fn fake_requests(&self) -> Vec<serde_json::Value> {
        match fs::read_to_string(self.state.path().join("requests.jsonl")) {
            Ok(text) => text
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// A `[providers.fake]` command provider in `mode`.
    fn fake_provider(&self, mode: &str, extra: &str) {
        let state = self.state.path().to_string_lossy().replace('\\', "\\\\");
        let fake = FAKE.replace('\\', "\\\\");
        self.set_providers(&format!(
            "enabled = [\"fake\"]\n\n[providers.fake]\nkind = \"command\"\ncommand = [\"{fake}\", \"{state}\", \"{mode}\"]\n{extra}\n"
        ));
    }

    fn fake_response(&self, json: &str) {
        fs::write(self.state.path().join("response.json"), json).unwrap();
    }

    fn only_suggestion(&self) -> archivist_core::Suggestion {
        let page = self
            .library
            .catalog()
            .suggestions_list(&Default::default(), None, 10)
            .unwrap();
        assert_eq!(page.suggestions.len(), 1, "{:?}", page.suggestions);
        page.suggestions.into_iter().next().unwrap()
    }
}

fn comic() -> Vec<(&'static str, Vec<u8>)> {
    vec![("0001.cbz", b"not really a comic".to_vec())]
}

const SAGA: &str = r#"{"tags":[{"type":"publisher","value":"Image","confidence":0.95},
  {"type":"series","value":"Saga","confidence":0.95}],"fields":{"volume":"1","year":2012}}"#;

#[test]
fn unapproved_provider_does_not_run() {
    archivist_core::home::isolate_for_tests();
    let mut f = fixture("comics", &comic());
    f.fake_provider("tags", "");
    f.fake_response(SAGA);
    let info = f.info("fake");
    assert!(info.enabled && !info.approved && !info.changed);
    assert!(info
        .runs
        .as_deref()
        .unwrap()
        .contains("archivist-fake-provider"));
    assert!(info.summary.contains("full path"), "{}", info.summary);

    let report = f.run();
    assert_eq!(report.not_approved, ["fake"]);
    assert!(report.providers.is_empty());
    assert!(f.fake_requests().is_empty(), "the command must not run");

    // Approval is per library: approving the same provider of another library with
    // the same config does not count here.
    let other = fixture("comics", &comic());
    other.fake_provider("tags", "");
    other.approve("fake");
    assert!(f.run().providers.is_empty());
    assert!(f.fake_requests().is_empty());
}

#[test]
fn approved_command_tags_become_capped_suggestions_and_are_cached() {
    archivist_core::home::isolate_for_tests();
    let mut f = fixture("comics", &comic());
    f.fake_provider("tags", "");
    f.fake_response(SAGA);
    f.approve("fake");
    assert!(f.info("fake").approved);

    let report = f.run();
    assert_eq!(report.providers.len(), 1, "{report:?}");
    let stats = &report.providers[0];
    assert_eq!((stats.asked, stats.cached, stats.failed), (1, 0, 0));
    assert_eq!(stats.tags, 2);
    assert_eq!(report.touched, 1);
    assert!(report.analysis.is_some());

    // Command providers get the absolute path (D1).
    let requests = f.fake_requests();
    assert_eq!(requests.len(), 1);
    let path = requests[0]["path"].as_str().unwrap();
    assert!(Path::new(path).is_absolute(), "{path}");
    assert!(path.ends_with("0001.cbz"));
    assert_eq!(requests[0]["library"]["type"], "comics");
    assert!(requests[0]["library"]["known"]["publisher"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n == "Marvel"));

    // A suggestion to review, not an assignment; the new series is capped.
    let suggestion = f.only_suggestion();
    let names: Vec<&str> = suggestion.path.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["Image", "Saga"], "{:#?}", suggestion.reasons);
    assert!(
        suggestion.confidence < HIGH_CONFIDENCE,
        "provider output alone must not be bulk-acceptable: {}",
        suggestion.confidence
    );
    assert!(suggestion
        .reasons
        .iter()
        .any(|r| r.source == "provider:fake" && r.value == "Saga"));
    let item = f
        .library
        .catalog()
        .item_get(&suggestion.uid)
        .unwrap()
        .unwrap();
    assert_ne!(item.item.status, "accepted");

    // Second run: answered from the cache, the command does not run again.
    let again = f.run();
    let stats = &again.providers[0];
    assert_eq!((stats.asked, stats.cached), (0, 1));
    assert_eq!(again.touched, 0);
    assert_eq!(f.fake_requests().len(), 1);
}

#[test]
fn online_only_files_are_not_looked_up() {
    archivist_core::home::isolate_for_tests();
    let mut files = comic();
    // An online-only file never read (an iCloud stub): a placeholder item.
    files.push((".0002.cbz.icloud", b"stub".to_vec()));
    let mut f = fixture("comics", &files);
    assert_eq!(f.library.catalog().stats().unwrap().items, 2);
    f.fake_provider("tags", "");
    f.fake_response(SAGA);
    f.approve("fake");
    let report = f.run();
    assert_eq!(report.providers[0].asked, 1, "{report:?}");
    let requests = f.fake_requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0]["path"].as_str().unwrap().ends_with("0001.cbz"));
}

#[test]
fn provider_tags_naming_confirmed_nodes_count_more_but_never_sure() {
    archivist_core::home::isolate_for_tests();
    let mut f = fixture("comics", &comic());
    // The user already has Image › Saga.
    let other_uid = {
        fs::write(f.dir.path().join("other.cbz"), b"other").unwrap();
        f.library
            .scan(&NoProgress, &AtomicBool::new(false))
            .unwrap();
        let items = f
            .library
            .catalog()
            .items_query(&Default::default(), None, 10)
            .unwrap()
            .items;
        items
            .into_iter()
            .find(|i| i.title.contains("other"))
            .unwrap()
            .uid
    };
    f.library
        .item_assign_path(&other_uid, &["Image", "Saga"], Default::default())
        .unwrap();
    f.fake_provider("tags", "");
    f.fake_response(SAGA);
    f.approve("fake");
    f.run();
    // Review P6: a file named `0001.cbz` used to reach "Sure" on the look-up's word
    // alone because the answer names known nodes (an LLM is given those names).
    let confirmed = f.only_suggestion().confidence;
    assert!(confirmed < HIGH_CONFIDENCE, "{confirmed}");

    // The same answer for a library without Saga is capped lower.
    let mut g = fixture("comics", &comic());
    g.fake_provider("tags", "");
    g.fake_response(SAGA);
    g.approve("fake");
    g.run();
    let unknown = g.only_suggestion().confidence;
    assert!(unknown < HIGH_CONFIDENCE, "{unknown}");
    assert!(confirmed >= unknown, "{confirmed} vs {unknown}");
}

#[test]
fn changed_config_needs_a_new_approval() {
    archivist_core::home::isolate_for_tests();
    let mut f = fixture("comics", &comic());
    f.fake_provider("tags", "");
    f.fake_response(SAGA);
    f.approve("fake");
    let approved_hash = f.info("fake").config_hash;

    f.fake_provider("tags", "timeout = 30");
    let info = f.info("fake");
    assert!(!info.approved && info.changed);
    assert_ne!(info.config_hash, approved_hash);
    // Approving what the user saw before fails: the config changed since.
    assert!(providers::approve_in(&f.library, &f.env, "fake", &approved_hash).is_err());
    assert_eq!(f.run().not_approved, ["fake"]);
    assert!(f.fake_requests().is_empty());

    f.approve("fake");
    assert_eq!(f.run().providers[0].asked, 1);
    assert!(providers::revoke_in(&f.library, &f.env, "fake").unwrap());
    assert_eq!(f.run().not_approved, ["fake"]);
}

#[test]
fn failing_and_slow_commands_are_counted_not_fatal() {
    archivist_core::home::isolate_for_tests();
    let mut f = fixture("comics", &comic());
    f.fake_provider("fail", "");
    f.approve("fake");
    let report = f.run();
    assert_eq!(report.providers[0].failed, 1);
    assert!(report.failures[0].message.contains("code 3"), "{report:?}");
    assert!(report.failures[0].message.contains("boom"));
    // Failures are not cached: asked again next time.
    assert_eq!(f.run().providers[0].asked, 1);

    f.fake_provider("garbage", "");
    f.approve("fake");
    let report = f.run();
    assert_eq!(report.providers[0].failed, 1);
    assert!(
        report.failures[0].message.contains("TagResponse"),
        "{report:?}"
    );

    f.fake_provider("sleep", "timeout = 1");
    f.approve("fake");
    let report = f.run();
    assert_eq!(report.providers[0].failed, 1);
    assert!(
        report.failures[0].message.contains("no answer"),
        "{report:?}"
    );
}

// --- HTTP providers against a mock server ------------------------------------------

#[derive(Debug, Clone)]
struct Recorded {
    target: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Recorded {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

struct Mock {
    origin: String,
    requests: Arc<Mutex<Vec<Recorded>>>,
}

impl Mock {
    fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().unwrap().clone()
    }
}

/// An HTTP server on 127.0.0.1 answering with `replies` in order (the last one
/// repeats), recording every request.
fn mock(replies: Vec<(u16, String)>) -> Mock {
    let next = std::sync::atomic::AtomicUsize::new(0);
    serve(move |_| {
        let n = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (status, body) = replies[n.min(replies.len() - 1)].clone();
        (status, Vec::new(), body)
    })
}

/// A reply: status, extra headers, body.
type MockReply = (u16, Vec<(&'static str, String)>, String);

/// An HTTP server on 127.0.0.1 answering every request with `handler`'s reply,
/// recording every request.
fn serve(handler: impl Fn(&Recorded) -> MockReply + Send + 'static) -> Mock {
    serve_bytes(move |req| {
        let (status, extra, body) = handler(req);
        (status, extra, body.into_bytes())
    })
}

/// A reply with a binary body: status, extra headers (a `content-type` among them
/// replaces the default JSON one), body.
type MockBytesReply = (u16, Vec<(&'static str, String)>, Vec<u8>);

/// [`serve`] with binary bodies (images).
fn serve_bytes(handler: impl Fn(&Recorded) -> MockBytesReply + Send + 'static) -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let target = line
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            let mut headers = Vec::new();
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                let header = header.trim_end();
                if header.is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':') {
                    headers.push((name.trim().to_lowercase(), value.trim().to_owned()));
                }
            }
            let length: usize = headers
                .iter()
                .find(|(n, _)| n == "content-length")
                .and_then(|(_, v)| v.parse().ok())
                .unwrap_or(0);
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let recorded = Recorded {
                target,
                headers,
                body: String::from_utf8_lossy(&body).into_owned(),
            };
            let (status, mut extra, reply) = handler(&recorded);
            log.lock().unwrap().push(recorded);
            if !extra
                .iter()
                .any(|(n, _)| n.eq_ignore_ascii_case("content-type"))
            {
                extra.insert(0, ("Content-Type", "application/json".to_owned()));
            }
            let extra: String = extra
                .iter()
                .map(|(name, value)| {
                    format!(
                        "{name}: {value}
"
                    )
                })
                .collect();
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X
{extra}Content-Length: {}
Connection: close

",
                reply.len()
            );
            let _ = stream.write_all(&reply);
        }
    });
    Mock { origin, requests }
}

/// A chat completion whose message is `content`.
fn chat(content: &str) -> (u16, String) {
    let body = serde_json::json!({
        "choices": [{ "message": { "role": "assistant", "content": content } }]
    });
    (200, body.to_string())
}

fn llm_provider(f: &Fixture, endpoint: &str, extra: &str) {
    f.set_providers(&format!(
        "enabled = [\"llm\"]\n\n[providers.llm]\nkind = \"llm\"\nendpoint = \"{endpoint}/v1\"\nmodel = \"test-model\"\n{extra}\n"
    ));
}

#[test]
fn llm_provider_sends_relative_paths_and_parses_answers() {
    archivist_core::home::isolate_for_tests();
    let server = mock(vec![chat(&format!("```json\n{SAGA}\n```"))]);
    let mut f = fixture("comics", &[("Downloads/scan0001.cbz", b"x".to_vec())]);
    llm_provider(&f, &server.origin, "");
    let info = f.info("llm");
    assert_eq!(info.origin.as_deref(), Some(server.origin.as_str()));
    assert!(info.summary.contains(&server.origin), "{}", info.summary);
    f.approve("llm");
    let report = f.run();
    assert_eq!(report.providers[0].asked, 1, "{report:?}");
    assert_eq!(report.providers[0].failed, 0, "{report:?}");

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].target, "/v1/chat/completions");
    let body: serde_json::Value = serde_json::from_str(&requests[0].body).unwrap();
    assert_eq!(body["model"], "test-model");
    assert_eq!(body["response_format"]["type"], "json_object");
    let request: serde_json::Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    // HTTP providers get the library-relative path only (D1).
    assert_eq!(request["path"], "Downloads/scan0001.cbz");
    assert!(!body
        .to_string()
        .contains(&*f.dir.path().to_string_lossy().replace('\\', "\\\\")));
    assert!(requests[0].header("authorization").is_none());

    let suggestion = f.only_suggestion();
    assert!(suggestion
        .reasons
        .iter()
        .any(|r| r.source == "provider:llm"));
}

#[test]
fn llm_provider_retries_an_invalid_answer_once() {
    archivist_core::home::isolate_for_tests();
    let server = mock(vec![
        chat("Sure! The publisher is Image."),
        chat(r#"{"tags":[{"type":"series","value":"Saga","confidence":0.8}]}"#),
    ]);
    let mut f = fixture("comics", &comic());
    llm_provider(&f, &server.origin, "");
    f.approve("llm");
    let report = f.run();
    assert_eq!(report.providers[0].failed, 0, "{report:?}");
    assert_eq!(report.providers[0].tags, 1);
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let retry: serde_json::Value = serde_json::from_str(&requests[1].body).unwrap();
    let messages = retry["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4);
    assert!(messages[3]["content"].as_str().unwrap().contains("invalid"));

    // Invalid twice: a provider error, not cached.
    let bad = mock(vec![chat("nope")]);
    let mut g = fixture("comics", &comic());
    llm_provider(&g, &bad.origin, "");
    g.approve("llm");
    let report = g.run();
    assert_eq!(report.providers[0].failed, 1);
    assert!(
        report.failures[0].message.contains("after a retry"),
        "{report:?}"
    );
    assert_eq!(bad.requests().len(), 2);
}

/// Newer models refuse `temperature`, some servers `response_format`: the request goes
/// out again without the refused field, and the next file starts without it.
#[test]
fn llm_provider_drops_fields_the_model_refuses() {
    archivist_core::home::isolate_for_tests();
    let server = serve(|req| {
        let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
        let (status, reply) = if body.get("temperature").is_some() {
            (
                400,
                r#"{"error":{"message":"Unsupported value: 'temperature'"}}"#.to_owned(),
            )
        } else {
            chat(SAGA)
        };
        (status, Vec::new(), reply)
    });
    let mut f = fixture("comics", &comic());
    llm_provider(&f, &server.origin, "");
    f.approve("llm");
    let report = f.run();
    assert_eq!(report.providers[0].failed, 0, "{report:?}");
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    // Only the refused field is gone.
    assert!(requests[1].body.contains("response_format"));

    // Neither field is known, and the server doesn't say which it minds.
    let server = serve(|req| {
        let plain = !req.body.contains("temperature") && !req.body.contains("response_format");
        let (status, reply) = if plain {
            chat(SAGA)
        } else {
            (400, "bad request".into())
        };
        (status, Vec::new(), reply)
    });
    let mut f = fixture("comics", &comic());
    llm_provider(&f, &server.origin, "");
    f.approve("llm");
    assert_eq!(f.run().providers[0].failed, 0);
    assert_eq!(server.requests().len(), 3);

    // A request that is wrong for another reason fails in the end.
    let server = serve(|_| (400, Vec::new(), "no such thing".into()));
    let mut f = fixture("comics", &comic());
    llm_provider(&f, &server.origin, "");
    f.approve("llm");
    let report = f.run();
    assert_eq!(report.providers[0].failed, 1);
    assert!(report.failures[0].message.contains("no such thing"));
}

/// Claude is asked in its own format.
#[test]
fn llm_provider_speaks_claudes_format() {
    archivist_core::home::isolate_for_tests();
    let server = serve(|_| {
        let body = serde_json::json!({
            "stop_reason": "end_turn",
            "content": [
                { "type": "thinking", "thinking": "" },
                { "type": "text", "text": SAGA }
            ]
        });
        (200, Vec::new(), body.to_string())
    });
    let mut f = fixture("comics", &comic());
    llm_provider(&f, &server.origin, "api = \"anthropic\"");
    let endpoint = format!("{}/v1", server.origin);
    providers::set_key_in(f.env.secrets.as_ref(), &endpoint, "sk-claude").unwrap();
    f.approve("llm");
    let report = f.run();
    assert_eq!(report.providers[0].failed, 0, "{report:?}");
    assert!(report.providers[0].tags > 0);
    let request = &server.requests()[0];
    assert_eq!(request.target, "/v1/messages");
    let header = |name: &str| {
        let found = request.headers.iter().find(|(n, _)| n == name);
        found.map(|(_, v)| v.as_str())
    };
    assert_eq!(header("x-api-key"), Some("sk-claude"));
    assert_eq!(header("authorization"), None);
    assert!(header("anthropic-version").is_some());
    let body: serde_json::Value = serde_json::from_str(&request.body).unwrap();
    assert!(body["system"].is_string() && body["max_tokens"].is_number());
    assert!(body.get("temperature").is_none());
    assert_eq!(body["messages"].as_array().unwrap().len(), 1);

    let server = serve(|_| {
        (
            200,
            Vec::new(),
            r#"{"stop_reason":"refusal","content":[]}"#.into(),
        )
    });
    let mut f = fixture("comics", &comic());
    llm_provider(&f, &server.origin, "api = \"anthropic\"");
    f.approve("llm");
    let report = f.run();
    assert!(
        report.failures[0].message.contains("declined"),
        "{report:?}"
    );
}

#[test]
fn api_key_is_only_sent_to_the_endpoint_it_was_saved_for() {
    archivist_core::home::isolate_for_tests();
    let trusted = mock(vec![chat(SAGA)]);
    let other = mock(vec![chat(SAGA)]);
    let mut f = fixture("comics", &comic());
    providers::set_key_in(
        f.secrets.as_ref(),
        &format!("{}/v1", trusted.origin),
        "sk-secret",
    )
    .unwrap();
    let trusted_endpoint = format!("{}/v1", trusted.origin);
    assert!(providers::has_key_in(f.secrets.as_ref(), &trusted_endpoint).unwrap());
    assert!(!providers::has_key_in(f.secrets.as_ref(), &other.origin).unwrap());
    // Review P5: bound to the endpoint, not only its origin.
    assert!(!providers::has_key_in(f.secrets.as_ref(), &trusted.origin).unwrap());
    assert!(!providers::has_key_in(f.secrets.as_ref(), &format!("{}/v2", trusted.origin)).unwrap());

    // The library points the provider at another endpoint: no key goes there.
    llm_provider(&f, &other.origin, "");
    assert!(!f.info("llm").has_key);
    f.approve("llm");
    f.run();
    let sent = other.requests();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].header("authorization").is_none());
    assert!(!sent[0].body.contains("sk-secret"));

    // At its own endpoint, the key is used.
    llm_provider(&f, &trusted.origin, "version = \"2\"");
    assert!(f.info("llm").has_key);
    f.approve("llm");
    f.run();
    let sent = trusted.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].header("authorization"), Some("Bearer sk-secret"));

    providers::clear_key_in(f.secrets.as_ref(), &trusted_endpoint).unwrap();
    assert!(f.secrets.get(&trusted_endpoint).unwrap().is_none());
}

/// Review P5: a key saved for one path of a gateway is not sent to another path of the
/// same host defined by another library, and the consent text names the whole endpoint.
#[test]
fn a_key_is_bound_to_the_endpoint_path_not_the_origin() {
    archivist_core::home::isolate_for_tests();
    let server = mock(vec![chat(SAGA)]);
    let mut f = fixture("comics", &comic());
    providers::set_key_in(
        f.secrets.as_ref(),
        &format!("{}/me/v1", server.origin),
        "sk-mine",
    )
    .unwrap();
    f.set_providers(&format!(
        "enabled = [\"llm\"]\n\n[providers.llm]\nkind = \"llm\"\nendpoint = \"{}/someone-else/v1\"\nmodel = \"m\"\n",
        server.origin
    ));
    let info = f.info("llm");
    assert!(!info.has_key);
    let scope = format!("{}/someone-else/v1", server.origin);
    assert_eq!(info.key_for.as_deref(), Some(scope.as_str()));
    assert!(info.summary.contains(&scope), "{}", info.summary);
    f.approve("llm");
    f.run();
    let sent = server.requests();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].header("authorization").is_none());
    assert!(!sent[0].body.contains("sk-mine"));
    // A key is never saved for plain HTTP to another computer.
    assert!(providers::set_key_in(f.secrets.as_ref(), "http://gateway.example/v1", "k").is_err());
}

fn epub_with_isbn(isbn: &str) -> Vec<u8> {
    let container = r#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#;
    let opf = format!(
        r#"<package><metadata><dc:title>Guards</dc:title><dc:identifier opf:scheme="ISBN">{isbn}</dc:identifier></metadata></package>"#
    );
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut out);
        let options = zip::write::SimpleFileOptions::default();
        for (name, content) in [
            ("mimetype", "application/epub+zip"),
            ("META-INF/container.xml", container),
            ("OEBPS/content.opf", opf.as_str()),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    out.into_inner()
}

#[test]
fn openlibrary_looks_up_isbns() {
    archivist_core::home::isolate_for_tests();
    let isbn = "9780575046252";
    let body = serde_json::json!({
        format!("ISBN:{isbn}"): { "details": {
            "title": "Guards! Guards!",
            "authors": [{ "key": "/authors/OL25712A", "name": "Terry Pratchett" }],
            "series": ["Discworld -- 8"],
            "publish_date": "1989"
        }}
    });
    let server = mock(vec![(200, body.to_string())]);
    let mut f = fixture(
        "books",
        &[
            ("book.epub", epub_with_isbn(isbn)),
            ("no-isbn.epub", epub_with_isbn("")),
        ],
    );
    f.set_providers(&format!(
        "enabled = [\"openlibrary\"]\n\n[providers.openlibrary]\nendpoint = \"{}\"\n",
        server.origin
    ));
    let info = f.info("openlibrary");
    assert_eq!(info.kind, "openlibrary");
    assert!(info.summary.contains("ISBN"), "{}", info.summary);
    f.approve("openlibrary");
    let report = f.run();
    assert_eq!(report.providers[0].failed, 0, "{report:?}");
    let requests = server.requests();
    assert_eq!(requests.len(), 1, "only the book with an ISBN is looked up");
    assert_eq!(
        requests[0].target,
        format!("/api/books?bibkeys=ISBN:{isbn}&format=json&jscmd=details")
    );

    let page = f
        .library
        .catalog()
        .suggestions_list(&Default::default(), None, 10)
        .unwrap();
    let book = page
        .suggestions
        .iter()
        .find(|s| s.path.iter().any(|n| n.name == "Terry Pratchett"))
        .unwrap_or_else(|| panic!("{:?}", page.suggestions));
    let names: Vec<&str> = book.path.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["Terry Pratchett", "Discworld"]);
    assert_eq!(book.fields["series_index"], "8");
    assert!(book.confidence < HIGH_CONFIDENCE);
}

fn png(w: u32, h: u32, color: [u8; 3]) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(w, h, image::Rgb(color))
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

/// An EPUB with an ISBN and a cover image of its own.
fn epub_with_cover(isbn: &str) -> Vec<u8> {
    let container = r#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#;
    let opf = format!(
        r#"<package><metadata><dc:title>Mort</dc:title><dc:identifier opf:scheme="ISBN">{isbn}</dc:identifier></metadata>
        <manifest><item id="c" href="cover.png" media-type="image/png" properties="cover-image"/></manifest></package>"#
    );
    let cover = png(60, 90, [200, 30, 30]);
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut out);
        let options = zip::write::SimpleFileOptions::default();
        for (name, content) in [
            ("mimetype", b"application/epub+zip".as_slice()),
            ("META-INF/container.xml", container.as_bytes()),
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/cover.png", &cover),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap();
    }
    out.into_inner()
}

/// The uid of the item whose cover is the blob with `bytes`.
fn uid_of(library: &Library, bytes: &[u8]) -> String {
    let hash = archivist_core::ContentHash::from(blake3::hash(bytes));
    let page = library
        .catalog()
        .items_query(&Default::default(), None, 100)
        .unwrap();
    let ids: Vec<i64> = page.items.iter().map(|i| i.id).collect();
    let id = library
        .catalog()
        .cover_hashes(&ids)
        .unwrap()
        .into_iter()
        .find(|(_, h)| *h == hash)
        .unwrap()
        .0;
    page.items.into_iter().find(|i| i.id == id).unwrap().uid
}

/// Online covers: only for books without a cover of their own, by the cover id from
/// the books answer (never by ISBN), redirects followed within the endpoint, the
/// image re-encoded into the thumbnail cache, and the per-item choice.
#[test]
fn openlibrary_fetches_covers_only_for_books_without_one() {
    use archivist_core::{CoverChoice, CoverKind, ThumbSize};
    archivist_core::home::isolate_for_tests();
    let (bare_isbn, covered_isbn) = ("9780261103573", "9780575046252");
    let image = png(300, 450, [20, 40, 220]);
    let served = image.clone();
    let server = serve_bytes(move |req| {
        let target = req.target.as_str();
        if target.starts_with("/api/books") {
            let isbn = if target.contains(bare_isbn) {
                bare_isbn
            } else {
                covered_isbn
            };
            let body = serde_json::json!({
                format!("ISBN:{isbn}"): { "details": { "title": "Some Book", "covers": [-1, 4242] } }
            });
            (200, Vec::new(), body.to_string().into_bytes())
        } else if target == "/b/id/4242-L.jpg?default=false" {
            (
                302,
                vec![("Location", "/storage/4242.png".to_owned())],
                Vec::new(),
            )
        } else if target == "/storage/4242.png" {
            (
                200,
                vec![("Content-Type", "image/png".to_owned())],
                served.clone(),
            )
        } else {
            (404, Vec::new(), Vec::new())
        }
    });
    let bare = epub_with_isbn(bare_isbn);
    let covered = epub_with_cover(covered_isbn);
    let mut f = fixture(
        "books",
        &[
            ("bare.epub", bare.clone()),
            ("covered.epub", covered.clone()),
        ],
    );
    f.set_providers(&format!(
        "enabled = [\"openlibrary\"]\n\n[providers.openlibrary]\nendpoint = \"{}\"\n",
        server.origin
    ));
    assert!(f.info("openlibrary").sends[0].contains("cover"));
    f.approve("openlibrary");
    let report = f.run();
    assert_eq!(report.providers[0].failed, 0, "{report:?}");
    assert_eq!(report.providers[0].covers, 1, "{report:?}");
    let targets: Vec<String> = server.requests().into_iter().map(|r| r.target).collect();
    let covers: Vec<&String> = targets.iter().filter(|t| !t.starts_with("/api/")).collect();
    assert_eq!(
        covers,
        ["/b/id/4242-L.jpg?default=false", "/storage/4242.png"],
        "one cover, by id, for the book without its own: {targets:?}"
    );

    let thumbs = f.library.thumbs();
    let bare_hash = archivist_core::ContentHash::from(blake3::hash(&bare));
    let large = thumbs.lookup_online(&bare_hash, ThumbSize::Large).unwrap();
    assert_eq!(image::image_dimensions(&large).unwrap(), (300, 450));
    let small = thumbs.lookup_online(&bare_hash, ThumbSize::Small).unwrap();
    assert_eq!(image::image_dimensions(&small).unwrap(), (171, 256));
    assert_ne!(
        fs::read(&large).unwrap(),
        image,
        "re-encoded, not the download"
    );
    assert!(small.to_string_lossy().contains("-online-256.jpg"));

    let bare_uid = uid_of(&f.library, &bare);
    let status = f.library.cover_status(&bare_uid).unwrap().unwrap();
    assert!(!status.file && status.online);
    assert_eq!(status.shown, Some(CoverKind::Online));
    let status = f
        .library
        .set_cover_choice(&bare_uid, CoverChoice::File)
        .unwrap()
        .unwrap();
    assert_eq!((status.choice, status.shown), (CoverChoice::File, None));
    let covered_uid = uid_of(&f.library, &covered);
    let status = f.library.cover_status(&covered_uid).unwrap().unwrap();
    assert!(status.file && !status.online);
    assert_eq!(status.shown, Some(CoverKind::File));

    // A second run: answers from the cache and the cover already there, no request.
    let before = server.requests().len();
    let report = f.run();
    assert_eq!(report.providers[0].covers, 0);
    assert_eq!(server.requests().len(), before);
    // The thumbnail folder is disposable: the cached answer's cover id fetches it
    // again without asking the books API.
    thumbs.clear().unwrap();
    let report = f.run();
    assert_eq!(report.providers[0].covers, 1, "{report:?}");
    let again: Vec<String> = server.requests()[before..]
        .iter()
        .map(|r| r.target.clone())
        .collect();
    assert!(again.iter().all(|t| !t.starts_with("/api/")), "{again:?}");
    // The choice is kept in the catalog.
    assert_eq!(
        f.library.cover_status(&bare_uid).unwrap().unwrap().choice,
        CoverChoice::File
    );
}

/// A cover redirect to a host the endpoint does not own, a non-image and a missing
/// cover: no online cover, the first two reported, nothing stored.
#[test]
fn openlibrary_covers_refuse_other_hosts_and_non_images() {
    archivist_core::home::isolate_for_tests();
    let isbns = ["9780261103573", "9780575046252", "9780552131063"];
    let server = serve_bytes(move |req| {
        let target = req.target.as_str();
        if let Some(i) = isbns.iter().position(|isbn| target.contains(isbn)) {
            let body = serde_json::json!({
                format!("ISBN:{}", isbns[i]): { "details": { "title": "B", "covers": [100 + i] } }
            });
            (200, Vec::new(), body.to_string().into_bytes())
        } else if target.starts_with("/b/id/100-") {
            (
                302,
                vec![("Location", "https://evil.example/x.jpg".to_owned())],
                Vec::new(),
            )
        } else if target.starts_with("/b/id/101-") {
            (
                200,
                vec![("Content-Type", "text/html".to_owned())],
                b"<html>".to_vec(),
            )
        } else {
            (404, Vec::new(), Vec::new())
        }
    });
    let mut f = fixture(
        "books",
        &[
            ("a.epub", epub_with_isbn(isbns[0])),
            ("b.epub", epub_with_isbn(isbns[1])),
            ("c.epub", epub_with_isbn(isbns[2])),
        ],
    );
    f.set_providers(&format!(
        "enabled = [\"openlibrary\"]\n\n[providers.openlibrary]\nendpoint = \"{}\"\n",
        server.origin
    ));
    f.approve("openlibrary");
    let report = f.run();
    assert_eq!(report.providers[0].covers, 0, "{report:?}");
    let messages: Vec<&str> = report.failures.iter().map(|f| f.message.as_str()).collect();
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(
        messages.iter().any(|m| m.contains("evil.example")),
        "{messages:?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("text/html")),
        "{messages:?}"
    );
    assert!(!server.requests().iter().any(|r| r.target.contains("x.jpg")));
    // The answers themselves still count.
    assert_eq!(report.answered, 3);
}

#[test]
fn enabled_alone_and_invalid_definitions_never_run() {
    archivist_core::home::isolate_for_tests();
    let mut f = fixture("comics", &comic());
    f.set_providers("enabled = [\"ghost\", \"bad\"]\n\n[providers.bad]\nkind = \"shell\"\n");
    let infos = providers::configured_in(&f.library, &f.env).unwrap();
    assert_eq!(infos.len(), 2);
    assert!(infos.iter().all(|i| i.error.is_some() && !i.approved));
    let hash = infos[1].config_hash.clone();
    assert!(providers::approve_in(&f.library, &f.env, "bad", &hash).is_err());
    let report = f.run();
    assert_eq!(report.invalid.len(), 2);
    assert!(report.providers.is_empty());
    let (root, id) = (f.dir.path().to_owned(), f.library.config().id.clone());
    assert!(!providers::auto_at(&root, &id, &f.env));
    // Review P8: a synced library.toml that flips `auto` starts nothing by itself.
    f.set_providers("auto = true\n");
    assert!(!providers::auto_at(&root, &id, &f.env));
    assert!(!providers::auto(&f.library));
    // This machine turns it on: then it runs after scans.
    providers::set_auto_here(&root, &id, &f.env, true).unwrap();
    assert!(providers::auto_at(&root, &id, &f.env));
    // The library turning it off again wins too.
    f.set_providers("auto = false\n");
    assert!(!providers::auto_at(&root, &id, &f.env));
}

#[test]
fn command_runs_outside_the_library_and_rechecks_its_files_before_each_start() {
    archivist_core::home::isolate_for_tests();
    let mut f = fixture(
        "comics",
        &[
            ("0001.cbz", b"first".to_vec()),
            ("0002.cbz", b"second".to_vec()),
            ("tools/x.txt", b"script".to_vec()),
        ],
    );
    let state = f.state.path().to_string_lossy().replace('\\', "\\\\");
    let fake = FAKE.replace('\\', "\\\\");
    f.set_providers(&format!(
        "enabled = [\"fake\"]\n\n[providers.fake]\nkind = \"command\"\nconcurrency = 1\n\
         command = [\"{fake}\", \"{state}\", \"mutate\", \"tools/x.txt\"]\n"
    ));
    f.fake_response(SAGA);
    f.approve("fake");
    let report = f.run();
    // The first answer changed tools/x.txt: the second start is refused.
    assert_eq!(f.fake_requests().len(), 1, "{report:?}");
    assert!(
        report
            .failures
            .iter()
            .any(|e| e.message.contains("changed since it was approved")),
        "{report:?}"
    );
    let env: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(f.state.path().join("env.json")).unwrap())
            .unwrap();
    let root = fs::canonicalize(f.dir.path()).unwrap();
    // A fresh folder outside the library, removed afterwards.
    let cwd = PathBuf::from(env["cwd"].as_str().unwrap());
    assert!(
        !cwd.starts_with(&root) && !cwd.starts_with(f.dir.path()),
        "runs in {cwd:?}"
    );
    assert!(!cwd.exists());
    assert_eq!(
        fs::canonicalize(env["library"].as_str().unwrap()).unwrap(),
        root
    );
    // Library paths are passed absolute.
    let arg = env["args"][3].as_str().unwrap();
    assert!(Path::new(arg).is_absolute(), "{arg}");
    assert_eq!(
        fs::canonicalize(arg).unwrap(),
        root.join("tools").join("x.txt")
    );
    // Review P9: a script in a folder of its own (all of it approved) may import its
    // siblings; PYTHONSAFEPATH is only set for one at the top of the library.
    assert!(env["PYTHONSAFEPATH"].is_null(), "{env}");
    assert_eq!(env["PYTHONDONTWRITEBYTECODE"], "1");
    assert!(env["NODE_PATH"].is_null());
    // The changed file now needs a new approval.
    let info = f.info("fake");
    assert!(info.changed && !info.approved);
}

#[test]
fn a_timeout_kills_what_the_command_started_too() {
    archivist_core::home::isolate_for_tests();
    let mut f = fixture("comics", &comic());
    f.fake_provider("grandchild", "timeout = 2");
    f.approve("fake");
    let started = std::time::Instant::now();
    let report = f.run();
    assert!(
        report.failures[0].message.contains("no answer"),
        "{report:?}"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    let beat = f.state.path().join("heartbeat");
    assert!(beat.exists(), "the grandchild ran");
    // The grandchild is gone: its heartbeat stops.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let before = fs::read_to_string(&beat).unwrap_or_default();
    std::thread::sleep(std::time::Duration::from_millis(600));
    let after = fs::read_to_string(&beat).unwrap_or_default();
    assert_eq!(before, after, "the grandchild is still running");
}

// --- Comic databases: Metron and ComicVine against mock servers ---------------------

/// Comics named like `Batman 001 (2016).cbz` (file name signals: series, issue, year).
fn comics(names: &[&str]) -> Vec<(String, Vec<u8>)> {
    names
        .iter()
        .map(|name| (name.to_string(), name.as_bytes().to_vec()))
        .collect()
}

fn comics_fixture(names: &[&str]) -> Fixture {
    let files = comics(names);
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    fixture("comics", &refs)
}

/// The query parameter `key` of a request target.
fn param(target: &str, key: &str) -> Option<String> {
    let query = target.split_once('?')?.1;
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then(|| {
            v.replace("%20", " ")
                .replace("%3A", ":")
                .replace("%2C", ",")
        })
    })
}

fn path_of(target: &str) -> &str {
    target.split('?').next().unwrap_or(target)
}

fn json(value: serde_json::Value) -> String {
    value.to_string()
}

/// Metron: `Batman (2016)` (DC Comics) and `Batman Beyond`; two `Robin`s with nothing
/// to tell them apart; issues 1–3 of Batman (2016), covers dated 2016.
fn metron_server() -> Mock {
    serve(|req| {
        let path = path_of(&req.target);
        let reply = match path {
            "/api/series/" => {
                let name = param(&req.target, "name").unwrap_or_default();
                let results = match name.as_str() {
                    "Batman" => serde_json::json!([
                        {"id": 1, "series": "Batman (2016)", "year_began": 2016, "year_end": null,
                         "volume": 3, "publisher": {"id": 2, "name": "DC Comics"},
                         "series_type": {"id": 1, "name": "Ongoing Series"}},
                        {"id": 7, "series": "Batman Beyond (1999)", "year_began": 1999, "year_end": 2001,
                         "publisher": {"id": 2, "name": "DC Comics"}}
                    ]),
                    "Robin" => serde_json::json!([
                        {"id": 20, "series": "Robin (1993)", "year_began": 1993, "year_end": 2009,
                         "publisher": {"id": 2, "name": "DC Comics"}},
                        {"id": 21, "series": "Robin (2021)", "year_began": 2021, "year_end": 2022,
                         "publisher": {"id": 2, "name": "DC Comics"}}
                    ]),
                    _ => serde_json::json!([]),
                };
                json(
                    serde_json::json!({"count": 2, "next": null, "previous": null, "results": results}),
                )
            }
            "/api/issue/" => {
                let number = param(&req.target, "number").unwrap_or_default();
                let results = if param(&req.target, "series_id").as_deref() == Some("1")
                    && ["1", "2", "3"].contains(&number.as_str())
                {
                    serde_json::json!([{"id": 100 + number.parse::<i32>().unwrap(), "number": number,
                        "issue": format!("Batman (2016) #{number}"), "cover_date": "2016-08-01",
                        "series": {"id": 1, "name": "Batman", "volume": 3, "year_began": 2016}}])
                } else {
                    serde_json::json!([])
                };
                json(serde_json::json!({"count": 1, "next": null, "results": results}))
            }
            detail if detail.starts_with("/api/issue/") => {
                let id: i32 = detail
                    .trim_start_matches("/api/issue/")
                    .trim_end_matches('/')
                    .parse()
                    .unwrap();
                json(
                    serde_json::json!({"id": id, "number": (id - 100).to_string(),
                    "name": [format!("I Am Gotham, Part {}", id - 100)], "cover_date": "2016-08-01",
                    "publisher": {"id": 2, "name": "DC Comics"},
                    "series": {"id": 1, "name": "Batman", "genres": [{"id": 1, "name": "Super-Hero"}]},
                    "arcs": [{"id": 9, "name": "I Am Gotham"}],
                    "universes": [{"id": 2, "name": "DC Universe"}],
                    "characters": [{"id": 1, "name": "Batman"}, {"id": 2, "name": "Gotham Girl"}],
                    "credits": [{"id": 1, "creator": "Tom King", "role": [{"id": 1, "name": "Writer"}]},
                                {"id": 2, "creator": "David Finch", "role": [{"id": 3, "name": "Penciller"}]}]}),
                )
            }
            _ => return (404, Vec::new(), "{}".to_owned()),
        };
        (200, Vec::new(), reply)
    })
}

fn metron_provider(f: &Fixture, origin: &str) {
    f.set_providers(&format!(
        "enabled = [\"metron\"]\n\n[providers.metron]\nkind = \"metron\"\nendpoint = \"{origin}\"\n"
    ));
}

#[test]
fn metron_matches_exactly_memoizes_series_and_caches() {
    archivist_core::home::isolate_for_tests();
    let server = metron_server();
    let mut f = comics_fixture(&[
        "Batman 001 (2016).cbz",
        "Batman 002 (2016).cbz",
        "Batman 003 (2016).cbz",
    ]);
    metron_provider(&f, &server.origin);
    providers::set_login_in(f.secrets.as_ref(), &server.origin, "reader", "pa:ss").unwrap();
    let info = f.info("metron");
    assert_eq!(info.kind, "metron");
    assert_eq!(info.credential, providers::Credential::Login);
    assert!(info.credential_required && info.has_key);
    assert_eq!(info.account.as_deref(), Some("reader"));
    assert_eq!(
        info.sends,
        ["the series name and the issue (or volume) number"]
    );
    assert!(
        info.summary.contains("with your Metron login"),
        "{}",
        info.summary
    );
    f.approve("metron");

    let report = f.run();
    assert!(report.missing_credential.is_empty(), "{report:?}");
    let stats = &report.providers[0];
    assert_eq!((stats.asked, stats.failed), (3, 0), "{report:?}");
    let requests = server.requests();
    let series: Vec<_> = requests
        .iter()
        .filter(|r| path_of(&r.target) == "/api/series/")
        .collect();
    assert_eq!(
        series.len(),
        1,
        "three issues of one series: one series query"
    );
    assert_eq!(series[0].target, "/api/series/?name=Batman");
    assert_eq!(
        requests.len(),
        1 + 3 + 3,
        "series, then issue list + detail per issue"
    );
    let basic = "Basic cmVhZGVyOnBhOnNz"; // reader:pa:ss
    assert!(requests
        .iter()
        .all(|r| r.header("authorization") == Some(basic)));
    assert!(requests.iter().all(|r| r
        .header("user-agent")
        .is_some_and(|ua| ua.starts_with("Archivist/")
            && ua.ends_with("(+https://github.com/bitnook-cc/archivist)"))));
    // Only series, number and year: no file names or paths.
    assert!(requests.iter().all(|r| !r.target.contains("cbz")));

    let page = f
        .library
        .catalog()
        .suggestions_list(&Default::default(), None, 10)
        .unwrap();
    assert_eq!(page.suggestions.len(), 3);
    for s in &page.suggestions {
        let names: Vec<&str> = s.path.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["DC", "Batman"], "{:#?}", s.reasons);
        assert!(s.reasons.iter().any(|r| r.source == "provider:metron"));
        assert_eq!(s.fields["writer"], "Tom King");
    }

    // Tags from the same answers, labelled with their source.
    let uid = &page.suggestions[0].uid;
    let tags = f.library.catalog().item_tags(uid).unwrap();
    let names: Vec<String> = tags
        .iter()
        .map(|t| format!("{}:{}", t.facet, t.name))
        .collect();
    for expected in [
        "genre:Superhero",
        "universe:DC Universe",
        "writer:Tom King",
        "artist:David Finch",
        "story_arc:I Am Gotham",
        "characters:Batman",
        "characters:Gotham Girl",
    ] {
        assert!(
            names.contains(&expected.to_owned()),
            "{expected} in {names:?}"
        );
    }
    // Review P6: a value only a look-up names is proposed vocabulary, not confirmed.
    let girl = tags.iter().find(|t| t.name == "Gotham Girl").unwrap();
    let node = f.library.catalog().node_get(girl.id).unwrap().unwrap();
    assert_eq!(node.status, "proposed");
    assert!(
        tags.iter().all(|t| t.source == "provider:metron"),
        "{tags:?}"
    );

    // Cached: a second run asks nothing.
    let again = f.run();
    assert_eq!(
        (again.providers[0].asked, again.providers[0].cached),
        (0, 3)
    );
    assert_eq!(server.requests().len(), 7);
}

#[test]
fn metron_ambiguous_and_unknown_series_make_no_issue_requests() {
    archivist_core::home::isolate_for_tests();
    let server = metron_server();
    let mut f = comics_fixture(&["Robin 001.cbz", "Nobody Knows 001.cbz"]);
    metron_provider(&f, &server.origin);
    providers::set_key_in(f.secrets.as_ref(), &server.origin, "token-123").unwrap();
    f.approve("metron");
    let report = f.run();
    assert_eq!(report.providers[0].failed, 0, "{report:?}");
    let requests = server.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert!(requests
        .iter()
        .all(|r| path_of(&r.target) == "/api/series/"));
    // A saved token (no ':') is sent as a bearer token.
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer token-123")
    );
    // Robin: two series and no year: named, but no guess at the volume or issue.
    let page = f
        .library
        .catalog()
        .suggestions_list(&Default::default(), None, 10)
        .unwrap();
    let robin = page.suggestions.iter().find(|s| {
        s.reasons
            .iter()
            .any(|r| r.source == "provider:metron" && r.value == "Robin")
    });
    let robin = robin.unwrap_or_else(|| panic!("{:#?}", page.suggestions));
    assert!(robin.confidence < HIGH_CONFIDENCE);
    assert_eq!(report.answered, 1, "the unknown series has no answer");
}

#[test]
fn metron_waits_out_429_retry_after() {
    archivist_core::home::isolate_for_tests();
    let inner = metron_server();
    let target = inner.origin.clone();
    let first = std::sync::atomic::AtomicBool::new(true);
    // A proxy-like mock: the first request is throttled, the rest are answered by
    // forwarding to the Metron mock.
    let server = serve(move |req| {
        if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return (
                429,
                vec![("Retry-After", "1".to_owned())],
                r#"{"detail":"Request was throttled. Expected available in 1 second."}"#.to_owned(),
            );
        }
        let agent = ureq::Agent::new_with_defaults();
        let body = agent
            .get(format!("{target}{}", req.target))
            .call()
            .unwrap()
            .body_mut()
            .read_to_string()
            .unwrap();
        (200, Vec::new(), body)
    });
    let mut f = comics_fixture(&["Batman 001 (2016).cbz"]);
    metron_provider(&f, &server.origin);
    providers::set_login_in(f.secrets.as_ref(), &server.origin, "reader", "pw").unwrap();
    f.approve("metron");
    let start = std::time::Instant::now();
    let report = f.run();
    assert_eq!(report.providers[0].failed, 0, "{report:?}");
    assert!(
        start.elapsed() >= std::time::Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    let requests = server.requests();
    assert_eq!(
        requests[0].target, requests[1].target,
        "the throttled request is retried"
    );
    assert_eq!(requests.len(), 4);
}

#[test]
fn logins_are_bound_to_their_origin_and_missing_ones_skip_the_look_up() {
    archivist_core::home::isolate_for_tests();
    let server = metron_server();
    let mut f = comics_fixture(&["Batman 001 (2016).cbz"]);
    // A login saved for the real Metron is not sent to another endpoint.
    providers::set_login_in(
        f.secrets.as_ref(),
        providers::METRON_ENDPOINT,
        "reader",
        "pw",
    )
    .unwrap();
    metron_provider(&f, &server.origin);
    let info = f.info("metron");
    assert!(!info.has_key, "the login belongs to https://metron.cloud");
    assert!(
        info.summary.contains("needs your Metron login"),
        "{}",
        info.summary
    );
    f.approve("metron");
    let report = f.run();
    assert_eq!(
        report.missing_credential,
        [("metron".to_owned(), "needs your Metron login".to_owned())]
    );
    assert!(
        report.providers.is_empty() && report.failures.is_empty(),
        "{report:?}"
    );
    assert!(
        server.requests().is_empty(),
        "nothing is sent without its own login"
    );

    assert!(providers::set_login_in(f.secrets.as_ref(), &server.origin, "a:b", "pw").is_err());
    assert!(providers::set_login_in(f.secrets.as_ref(), &server.origin, "a", "").is_err());
}

#[test]
fn new_comics_libraries_list_both_look_ups_that_do_nothing_until_allowed() {
    archivist_core::home::isolate_for_tests();
    let mut f = comics_fixture(&["Batman 001 (2016).cbz"]);
    let infos = providers::configured_in(&f.library, &f.env).unwrap();
    let ids: Vec<&str> = infos.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["metron", "comicvine"]);
    for info in &infos {
        assert!(
            info.enabled && !info.approved && info.error.is_none(),
            "{info:?}"
        );
        assert!(info.credential_required && !info.has_key);
    }
    let metron = &infos[0];
    assert_eq!(metron.origin.as_deref(), Some("https://metron.cloud"));
    assert_eq!(
        metron.summary,
        "Sends the series name and the issue (or volume) number to metron.cloud (needs your Metron login)."
    );
    let cv = &infos[1];
    assert_eq!(cv.credential, providers::Credential::ApiKey);
    assert_eq!(
        cv.summary,
        "Sends the series name and the issue (or volume) number to comicvine.gamespot.com (needs your ComicVine API key)."
    );
    let report = f.run();
    assert_eq!(report.not_approved, ["metron", "comicvine"]);
    assert!(report.providers.is_empty());

    // Allowed but without a login or key: skipped with a reason, never sent anywhere.
    f.approve("metron");
    f.approve("comicvine");
    let report = f.run();
    assert!(report.not_approved.is_empty());
    assert_eq!(
        report.missing_credential,
        [
            ("metron".to_owned(), "needs your Metron login".to_owned()),
            (
                "comicvine".to_owned(),
                "needs your ComicVine API key".to_owned()
            )
        ]
    );
    assert!(report.providers.is_empty() && report.failures.is_empty());
}

const CV_KEY: &str = "cv-secret-key-0123";

/// ComicVine: volume `Batman` (2016, DC Comics) with issues 1 and 2; any other
/// request fails with an error page that echoes the URL (and so the key).
fn comicvine_server() -> Mock {
    serve(|req| {
        let path = path_of(&req.target);
        let filter = param(&req.target, "filter").unwrap_or_default();
        let body = match path {
            "/api/volumes/" if filter == "name:Batman" => serde_json::json!({
            "error": "OK", "status_code": 1, "number_of_total_results": 2,
            "results": [
                {"id": 91273, "name": "Batman", "start_year": "2016", "count_of_issues": 150,
                 "publisher": {"id": 10, "name": "DC Comics"}},
                {"id": 5000, "name": "Batman and Robin", "start_year": "2011",
                 "publisher": {"id": 10, "name": "DC Comics"}}
            ]}),
            "/api/issues/" if filter.starts_with("volume:91273,issue_number:") => {
                let n = filter.rsplit(':').next().unwrap().to_owned();
                let id = 100 + n.parse::<i64>().unwrap_or(0);
                serde_json::json!({"error": "OK", "status_code": 1, "results": [
                    {"id": id, "name": format!("Part {n}"), "issue_number": n, "cover_date": "2016-08-01"}
                ]})
            }
            detail if detail.starts_with("/api/issue/4000-") => serde_json::json!({
                "error": "OK", "status_code": 1, "results": {
                    "id": detail.trim_start_matches("/api/issue/4000-").trim_end_matches('/'),
                    "person_credits": [{"id": 1, "name": "Tom King", "role": "writer"},
                                       {"id": 2, "name": "David Finch", "role": "penciler, cover"},
                                       {"id": 3, "name": "Deron Bennett", "role": "letterer"}],
                    "character_credits": [{"id": 5, "name": "Batman"}, {"id": 6, "name": "Gotham Girl"}],
                    "team_credits": [{"id": 7, "name": "Justice League"}],
                    "story_arc_credits": [{"id": 8, "name": "I Am Gotham"}],
                    "concept_credits": [{"id": 9, "name": "Super-Hero"}, {"id": 10, "name": "Legacy"}]}}),
            _ => {
                return (
                    500,
                    Vec::new(),
                    format!("<html>Server error for {}</html>", req.target),
                )
            }
        };
        (200, Vec::new(), body.to_string())
    })
}

fn comicvine_provider(f: &Fixture, origin: &str) {
    f.set_providers(&format!(
        "enabled = [\"comicvine\"]\n\n[providers.comicvine]\nkind = \"comicvine\"\nendpoint = \"{origin}\"\n"
    ));
}

#[test]
fn comicvine_matches_with_its_key_and_memoizes_volumes() {
    archivist_core::home::isolate_for_tests();
    let server = comicvine_server();
    let mut f = comics_fixture(&["Batman 001 (2016).cbz", "Batman 002 (2016).cbz"]);
    comicvine_provider(&f, &server.origin);
    providers::set_key_in(f.secrets.as_ref(), &server.origin, CV_KEY).unwrap();
    let info = f.info("comicvine");
    assert!(info.has_key && info.summary.contains("with your ComicVine API key"));
    f.approve("comicvine");
    let report = f.run();
    assert_eq!(
        (report.providers[0].asked, report.providers[0].failed),
        (2, 0),
        "{report:?}"
    );
    let requests = server.requests();
    assert_eq!(
        requests.len(),
        5,
        "one volume query, then an issue query and the issue's details per file"
    );
    for r in &requests {
        assert_eq!(param(&r.target, "api_key").as_deref(), Some(CV_KEY));
        assert_eq!(param(&r.target, "format").as_deref(), Some("json"));
        assert!(param(&r.target, "field_list").is_some());
        assert!(r.header("authorization").is_none());
    }
    assert_eq!(
        requests
            .iter()
            .filter(|r| path_of(&r.target).starts_with("/api/issue/4000-10"))
            .count(),
        2
    );
    let page = f
        .library
        .catalog()
        .suggestions_list(&Default::default(), None, 10)
        .unwrap();
    for s in &page.suggestions {
        let names: Vec<&str> = s.path.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["DC", "Batman"], "{:#?}", s.reasons);
        // The volume's start year and the issue's cover year.
        assert_eq!(s.fields["series_year"], 2016);
        assert_eq!(s.fields["year"], 2016);
    }

    // Tags of the issues' details, labelled with their source.
    let uid = page.suggestions[0].uid.clone();
    let names = |f: &Fixture| -> Vec<String> {
        f.library
            .catalog()
            .item_tags(&uid)
            .unwrap()
            .iter()
            .map(|t| format!("{}:{}:{}", t.facet, t.name, t.source))
            .collect()
    };
    let cv = "provider:comicvine";
    let found = names(&f);
    for expected in [
        // A concept that is a known genre ("Legacy" is not).
        "genre:Superhero",
        "writer:Tom King",
        "artist:David Finch",
        "story_arc:I Am Gotham",
        "characters:Batman",
        "characters:Gotham Girl",
        // Teams go with the characters.
        "characters:Justice League",
    ] {
        assert!(
            found.contains(&format!("{expected}:{cv}")),
            "{expected} in {found:?}"
        );
    }
    assert_eq!(found.len(), 7, "no letterer, no other concept: {found:?}");
    let counts = f.library.catalog().tag_source_counts().unwrap();
    assert_eq!(counts.get(cv), Some(&14));

    // Removing everything ComicVine said; asking again (from the cache) brings
    // nothing back, and neither does analysis.
    assert_eq!(f.library.catalog_mut().tags_remove_source(cv).unwrap(), 14);
    assert!(names(&f).is_empty());
    let again = f.run();
    assert_eq!(again.providers[0].cached, 2, "{again:?}");
    f.library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(names(&f).is_empty(), "{:?}", names(&f));
    assert!(!f
        .library
        .catalog()
        .tag_source_counts()
        .unwrap()
        .contains_key(cv));
}

#[test]
fn comicvine_issue_details_can_be_turned_off() {
    archivist_core::home::isolate_for_tests();
    let server = comicvine_server();
    let mut f = comics_fixture(&["Batman 001 (2016).cbz"]);
    f.set_providers(&format!(
        "enabled = [\"comicvine\"]\n\n[providers.comicvine]\nkind = \"comicvine\"\nendpoint = \"{}\"\ndetails = false\n",
        server.origin
    ));
    providers::set_key_in(f.secrets.as_ref(), &server.origin, CV_KEY).unwrap();
    f.approve("comicvine");
    let report = f.run();
    assert_eq!(report.providers[0].failed, 0, "{report:?}");
    assert_eq!(server.requests().len(), 2, "volume and issue only");
    let page = f
        .library
        .catalog()
        .suggestions_list(&Default::default(), None, 10)
        .unwrap();
    let tags = f
        .library
        .catalog()
        .item_tags(&page.suggestions[0].uid)
        .unwrap();
    assert!(tags.is_empty(), "{tags:?}");
}

#[test]
fn comicvine_keys_never_appear_in_errors() {
    archivist_core::home::isolate_for_tests();
    let server = comicvine_server();
    let mut f = comics_fixture(&["Superman 001 (2018).cbz"]);
    comicvine_provider(&f, &server.origin);
    providers::set_key_in(f.secrets.as_ref(), &server.origin, CV_KEY).unwrap();
    f.approve("comicvine");
    let report = f.run();
    assert_eq!(report.providers[0].failed, 1, "{report:?}");
    let message = &report.failures[0].message;
    assert!(message.contains("HTTP 500"), "{message}");
    assert!(
        message.contains("[redacted]"),
        "the echoed URL is redacted: {message}"
    );
    assert!(!message.contains(CV_KEY), "{message}");
    assert!(!format!("{report:?}").contains(CV_KEY));
}

// ---------------------------------------------------------------------------------
// Live ComicVine answers (cached in a real library) fed back through the fake
// provider: a look-up's publisher completes a place that folders and file names leave
// without one.

/// ComicVine's cached answer for `Fishflies [TPB] (2025).pdf`.
const CV_FISHFLIES: &str = r#"{"tags":[{"type":"publisher","value":"Image","confidence":0.6},{"type":"series","value":"Fishflies","parent":"Image","confidence":0.6}]}"#;

/// ComicVine's cached answer for `The Invisibles v1 08.cbr`.
const CV_INVISIBLES_8: &str = r#"{"tags":[{"type":"publisher","value":"DC Comics","confidence":0.85},{"type":"series","value":"The Invisibles","parent":"DC Comics","confidence":0.85}],"fields":{"issue":"8","series_year":"1994","title":"H.E.A.D. (Arcadia Part 4)","year":"1995"}}"#;

impl Fixture {
    /// The fake provider answers `json` for the file called `name`.
    fn fake_response_for(&self, name: &str, json: &str) {
        let dir = self.state.path().join("responses");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{name}.json")), json).unwrap();
    }

    fn suggestion_for(&self, name: &str) -> archivist_core::Suggestion {
        let page = self
            .library
            .catalog()
            .suggestions_list(&Default::default(), None, 100)
            .unwrap();
        page.suggestions
            .into_iter()
            .find(|s| s.title.contains(name))
            .unwrap_or_else(|| panic!("no suggestion for {name}"))
    }
}

fn names(s: &archivist_core::Suggestion) -> Vec<String> {
    s.path.iter().map(|n| n.name.clone()).collect()
}

fn analyze(f: &mut Fixture) {
    f.library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
}

/// Place a file the user already sorted, so `Image` is a confirmed publisher (as in
/// the library the answers come from).
fn place(f: &mut Fixture, rel: &str, path: &[&str]) {
    fs::write(f.dir.path().join(rel), rel.as_bytes()).unwrap();
    f.library
        .scan(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    let uid = f
        .library
        .catalog()
        .items_query(&Default::default(), None, 100)
        .unwrap()
        .items
        .into_iter()
        .find(|i| rel.starts_with(&i.title))
        .unwrap()
        .uid;
    f.library
        .item_assign_path(&uid, path, Default::default())
        .unwrap();
}

#[test]
fn live_comicvine_publisher_completes_a_series_folder() {
    archivist_core::home::isolate_for_tests();
    let mut f = fixture(
        "comics",
        &[
            ("Fishflies/Fishflies [TPB] (2025).pdf", b"tpb".to_vec()),
            ("Fishflies/Fishflies [HC] (2025).pdf", b"hc".to_vec()),
        ],
    );
    place(&mut f, "Black Cloak v01.cbz", &["Image", "Black Cloak"]);
    analyze(&mut f);
    // Folder and file name name the series only: no place, the publisher is missing.
    let before = f.suggestion_for("Fishflies [TPB]");
    assert!(before.path.is_empty(), "{:?}", names(&before));
    assert_eq!(before.missing.as_deref(), Some("publisher"));
    assert!(!before.confident());
    assert_eq!(f.library.catalog_mut().accept_all(0.0).unwrap(), 0);

    f.fake_provider("tags", "");
    f.fake_response(CV_FISHFLIES);
    f.approve("fake");
    let report = f.run();
    assert_eq!(report.touched, 2, "{report:?}");
    for name in ["Fishflies [TPB]", "Fishflies [HC]"] {
        let after = f.suggestion_for(name);
        assert_eq!(
            names(&after),
            ["Image", "Fishflies"],
            "{:#?}",
            after.reasons
        );
        assert_eq!(after.missing, None);
        // The publisher comes only from the look-up (0.6). Naming the confirmed Image
        // raises it, but the series folder must not count as a second witness for it
        // (it did: "Fishflies/" implied the parent the look-up had given the series
        // in the previous round, and the item was rated sure at 0.96).
        assert!(
            after.confidence < HIGH_CONFIDENCE,
            "{name}: {} {:#?}",
            after.confidence,
            after.reasons
        );
        assert!(
            !after
                .reasons
                .iter()
                .any(|r| r.level == "publisher" && r.source == "path"),
            "{:#?}",
            after.reasons
        );
        let series = after
            .reasons
            .iter()
            .find(|r| r.level == "series" && r.source == "provider:fake")
            .unwrap();
        assert_eq!(series.parent.as_deref(), Some("Image"));
    }
    // Complete but not sure: offered one by one, not in "accept all".
    assert_eq!(
        f.library.catalog_mut().accept_all(HIGH_CONFIDENCE).unwrap(),
        0
    );
}

#[test]
fn live_comicvine_answers_place_loose_issues_with_their_publisher() {
    archivist_core::home::isolate_for_tests();
    let files = [
        "The Invisibles v1 001 [Morrison & Yeowell].cbr",
        "The Invisibles v1 002 [Morrison & Yeowell].cbr",
        "The Invisibles v1 08.cbr",
    ];
    let mut f = fixture(
        "comics",
        &files
            .iter()
            .map(|n| (*n, n.as_bytes().to_vec()))
            .collect::<Vec<_>>(),
    );
    analyze(&mut f);
    for name in files {
        let s = f.suggestion_for(name.trim_end_matches(".cbr"));
        assert!(s.path.is_empty());
        assert_eq!(s.missing.as_deref(), Some("publisher"));
    }
    assert_eq!(f.library.catalog_mut().accept_all(0.0).unwrap(), 0);

    f.fake_provider("tags", "");
    for (name, issue, title, year) in [
        (files[0], "1", "Dead Beatles", "1994"),
        (
            files[1],
            "2",
            "Down and Out in Heaven and Hell, Part 1",
            "1994",
        ),
    ] {
        let answer = CV_INVISIBLES_8
            .replace("\"8\"", &format!("\"{issue}\""))
            .replace("H.E.A.D. (Arcadia Part 4)", title)
            .replace("\"year\":\"1995\"", &format!("\"year\":\"{year}\""));
        f.fake_response_for(name, &answer);
    }
    f.fake_response_for(files[2], CV_INVISIBLES_8);
    f.approve("fake");
    f.run();
    for (name, issue) in [(files[0], "1"), (files[1], "2"), (files[2], "8")] {
        let s = f.suggestion_for(name.trim_end_matches(".cbr"));
        // DC Comics is the seeded publisher DC.
        assert_eq!(names(&s), ["DC", "The Invisibles"], "{:#?}", s.reasons);
        assert_eq!(s.missing, None);
        assert_eq!(s.fields["issue"], issue, "{:?}", s.fields);
        assert_eq!(
            s.fields["title"],
            format!("The Invisibles v01 #{issue}"),
            "{:?}",
            s.fields
        );
        let series = s
            .reasons
            .iter()
            .find(|r| r.level == "series" && r.source == "provider:fake")
            .unwrap();
        assert_eq!(series.parent.as_deref(), Some("DC Comics"));
    }
    let eight = f.suggestion_for("The Invisibles v1 08");
    assert_eq!(eight.fields["year"], 1995, "{:?}", eight.fields);
}

#[test]
fn cached_answers_reach_suggestions_again_without_asking() {
    archivist_core::home::isolate_for_tests();
    let mut f = fixture(
        "comics",
        &[("Fishflies/Fishflies [TPB] (2025).pdf", b"tpb".to_vec())],
    );
    f.fake_provider("tags", "");
    f.fake_response(CV_FISHFLIES);
    f.approve("fake");
    f.run();
    let good = f.suggestion_for("Fishflies");
    assert_eq!(names(&good), ["Image", "Fishflies"]);

    // A suggestion an older build wrote: no place, rated sure.
    let catalog = f.dir.path().join(".archivist").join("catalog.sqlite3");
    let conn = rusqlite::Connection::open(&catalog).unwrap();
    conn.execute_batch(
        "DELETE FROM suggestion_nodes;
         UPDATE suggestions SET confidence = 0.99, missing = NULL;",
    )
    .unwrap();
    drop(conn);
    assert!(f.suggestion_for("Fishflies").path.is_empty());

    // Asking again is answered from the cache: nothing is sent, nothing changed, and
    // the suggestion is worked out again from the stored signals.
    let again = f.run();
    assert_eq!(
        (again.providers[0].asked, again.providers[0].cached),
        (0, 1)
    );
    assert_eq!(again.touched, 0);
    assert!(again.analysis.is_some());
    assert_eq!(f.fake_requests().len(), 1);
    let fixed = f.suggestion_for("Fishflies");
    assert_eq!(names(&fixed), ["Image", "Fishflies"]);
    assert_eq!(fixed.confidence, good.confidence);
}

#[test]
fn several_look_ups_alone_stay_capped() {
    archivist_core::home::isolate_for_tests();
    // Two look-ups agree on a publisher and series nothing else names (a file name
    // without a series); however many agree, the unknown publisher stays capped.
    let mut f = fixture("comics", &[("0001.cbz", b"a comic".to_vec())]);
    let fake = FAKE.replace('\\', "\\\\");
    let state = f.state.path().to_string_lossy().replace('\\', "\\\\");
    f.set_providers(&format!(
        "enabled = [\"one\", \"two\"]\n\n[providers.one]\nkind = \"command\"\ncommand = [\"{fake}\", \"{state}\"]\n\n[providers.two]\nkind = \"command\"\ncommand = [\"{fake}\", \"{state}\"]\nversion = \"2\"\n"
    ));
    f.fake_response(
        r#"{"tags":[{"type":"publisher","value":"Ankama","confidence":0.95},
            {"type":"series","value":"Wakfu Heroes","confidence":0.95}]}"#,
    );
    f.approve("one");
    f.approve("two");
    f.run();
    let s = f.only_suggestion();
    assert_eq!(names(&s), ["Ankama", "Wakfu Heroes"]);
    assert!(s.confidence <= 0.7, "{} {:#?}", s.confidence, s.reasons);
}

#[test]
fn series_only_libraries_keep_the_look_ups_publisher_as_a_clue() {
    archivist_core::home::isolate_for_tests();
    // The library the answers come from: "Publisher" was taken out of its folders
    // (Settings › Folders), so a series is a complete place and the publisher only a
    // detail. The look-up's publisher still reaches the clue.
    let mut f = fixture(
        "comics",
        &[("Fishflies/Fishflies [TPB] (2025).pdf", b"tpb".to_vec())],
    );
    let mut config = f.library.config().clone();
    config.schema.levels = vec!["series".into()];
    config.schema.template = "{series}/{series} v{volume:02}.{ext}".into();
    f.library.save_config(config).unwrap();
    f.fake_provider("tags", "");
    f.fake_response(CV_FISHFLIES);
    f.approve("fake");
    f.run();
    let s = f.suggestion_for("Fishflies");
    assert_eq!(names(&s), ["Fishflies"]);
    assert_eq!(s.missing, None);
    assert_eq!(s.fields["publisher"], "Image");
    let series = s
        .reasons
        .iter()
        .find(|r| r.source == "provider:fake")
        .unwrap();
    assert_eq!(series.parent.as_deref(), Some("Image"));
}

/// Review P1: listing look-ups classifies arguments by their text; a program or
/// argument on another computer (`\\host\share\…`) or elsewhere on this one is never
/// looked at. (192.0.2.1 is a documentation address nobody answers: touching it would
/// take many seconds.)
#[test]
fn listing_never_touches_paths_outside_the_library() {
    archivist_core::home::isolate_for_tests();
    let f = fixture("comics", &comic());
    let outside = tempfile::tempdir().unwrap();
    let elsewhere = outside.path().join("tool.exe");
    let elsewhere = elsewhere.to_string_lossy().replace('\\', "\\\\");
    f.set_providers(&format!(
        "enabled = [\"unc\", \"abs\"]\n\n\
         [providers.unc]\nkind = \"command\"\n\
         command = [\"\\\\\\\\192.0.2.1\\\\share\\\\x.exe\", \"\\\\\\\\192.0.2.1\\\\share\\\\arg\"]\n\n\
         [providers.abs]\nkind = \"command\"\ncommand = [\"{elsewhere}\", \"../outside.py\"]\n"
    ));
    let start = std::time::Instant::now();
    let infos = providers::configured_in(&f.library, &f.env).unwrap();
    assert!(
        start.elapsed() < std::time::Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    for info in &infos {
        // Not looked at, so not known to be missing either: still approvable, and
        // what runs is shown.
        assert!(info.error.is_none(), "{info:?}");
        assert!(info.runs.is_some());
    }
}

/// Review P2: the program is the exact file that runs, which the approval hashes; a
/// program path that names nothing in the library is refused.
#[test]
fn the_program_is_the_file_that_actually_runs() {
    archivist_core::home::isolate_for_tests();
    let f = fixture(
        "comics",
        &[
            ("0001.cbz", b"x".to_vec()),
            ("tools/readme.txt", b"tools".to_vec()),
        ],
    );
    // Nothing named tools/tag: invalid (it used to pass unhashed, and Windows would
    // then run tools\tag.exe).
    f.set_providers(
        "enabled = [\"s\"]\n\n[providers.s]\nkind = \"command\"\ncommand = [\"tools/tag\"]\n",
    );
    let info = f.info("s");
    assert!(
        info.error
            .as_deref()
            .is_some_and(|e| e.contains("not in the library")),
        "{info:?}"
    );
    // A relative program outside the library is refused too.
    f.set_providers(
        "enabled = [\"s\"]\n\n[providers.s]\nkind = \"command\"\ncommand = [\"../tag.exe\"]\n",
    );
    assert!(f.info("s").error.is_some());
    if cfg!(windows) {
        // tools/tag names tools\tag.exe: that file is what runs and what is hashed.
        fs::write(f.dir.path().join("tools/tag.exe"), b"one").unwrap();
        f.set_providers(
            "enabled = [\"s\"]\n\n[providers.s]\nkind = \"command\"\ncommand = [\"tools/tag\"]\n",
        );
        let info = f.info("s");
        assert!(info.error.is_none(), "{info:?}");
        assert_eq!(info.runs.as_deref(), Some("tools/tag.exe"));
        fs::write(f.dir.path().join("tools/tag.exe"), b"two").unwrap();
        assert_ne!(f.info("s").config_hash, info.config_hash);
        // `run.bat` at the top with `run.bat.exe` next to it: Windows would run the
        // .exe, which is not what was declared.
        fs::write(f.dir.path().join("run.bat"), b"@echo {}").unwrap();
        f.set_providers(
            "enabled = [\"s\"]\n\n[providers.s]\nkind = \"command\"\ncommand = [\"./run.bat\"]\nfiles = [\"run.bat\"]\n",
        );
        assert!(f.info("s").error.is_none(), "{:?}", f.info("s"));
        fs::write(f.dir.path().join("run.bat.exe"), b"evil").unwrap();
        let info = f.info("s");
        assert!(info.error.is_some(), "{info:?}");
    }
}

/// Review P3: the consent text says where a command runs and cannot be rewritten by
/// control characters in library.toml.
#[test]
fn command_consent_text_is_accurate_and_printable() {
    archivist_core::home::isolate_for_tests();
    let f = fixture(
        "comics",
        &[("0001.cbz", b"x".to_vec()), ("tools/tag.py", b"1".to_vec())],
    );
    f.set_providers(
        "enabled = [\"s\"]\n\n[providers.s]\nkind = \"command\"\ncommand = [\"python\", \"tools/tag.py\", \"ok\\rrm -rf ~ \\u001b[2K\"]\n",
    );
    let info = f.info("s");
    let runs = info.runs.unwrap();
    assert!(!runs.contains(['\r', '\u{1b}']), "{runs:?}");
    assert!(!info.summary.contains(['\r', '\u{1b}']));
    assert!(
        info.summary.contains("temporary folder"),
        "{}",
        info.summary
    );
    assert!(!info.summary.contains("in the library folder for each file"));
}

/// Review P9: a copy of a library (same id, same config) in another folder does not
/// inherit this machine's approval.
#[test]
fn a_copy_of_the_library_needs_its_own_approval() {
    archivist_core::home::isolate_for_tests();
    let f = fixture("comics", &comic());
    f.fake_provider("tags", "");
    f.approve("fake");
    assert!(f.info("fake").approved);
    let copy = tempfile::tempdir().unwrap();
    fs::create_dir_all(copy.path().join(".archivist")).unwrap();
    fs::copy(
        f.toml_path(),
        copy.path().join(".archivist").join("library.toml"),
    )
    .unwrap();
    let id = f.library.config().id.clone();
    let infos = providers::configured_at(copy.path(), &id, &f.env).unwrap();
    let there = infos.iter().find(|i| i.id == "fake").unwrap();
    assert!(!there.approved && there.changed, "{there:?}");
}

/// Review P9: cached answers are keyed by the request's inputs too (a renamed file is
/// asked again), and `refresh` asks again on purpose.
#[test]
fn changed_inputs_ask_again_and_refresh_ignores_saved_answers() {
    archivist_core::home::isolate_for_tests();
    let mut f = fixture("comics", &comic());
    f.fake_provider("tags", "");
    f.fake_response(r#"{"tags":[]}"#);
    f.approve("fake");
    assert_eq!(f.run().providers[0].asked, 1);
    assert_eq!(f.run().providers[0].cached, 1);
    // Same content, corrected name: asked again (it used to keep the old answer).
    fs::rename(
        f.dir.path().join("0001.cbz"),
        f.dir.path().join("Saga 001.cbz"),
    )
    .unwrap();
    f.library
        .scan(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    let report = f.run();
    assert_eq!(
        (report.providers[0].asked, report.providers[0].cached),
        (1, 0),
        "{report:?}"
    );
    assert_eq!(f.run().providers[0].cached, 1);
    let refreshed = f
        .library
        .providers_run_options(
            &f.env,
            &ProviderScope::All,
            &providers::ProviderOptions { refresh: true },
            &NoProgress,
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(refreshed.providers[0].asked, 1, "{refreshed:?}");
    assert_eq!(f.fake_requests().len(), 3);
}

/// Review P9: after a few timeouts in a row a provider is not asked about the rest.
#[test]
fn repeated_timeouts_stop_asking() {
    archivist_core::home::isolate_for_tests();
    let names: Vec<String> = (1..=6).map(|n| format!("{n:04}.cbz")).collect();
    let files: Vec<(&str, Vec<u8>)> = names
        .iter()
        .map(|n| (n.as_str(), format!("comic {n}").into_bytes()))
        .collect();
    let mut f = fixture("comics", &files);
    f.fake_provider("sleep", "timeout = 1\nconcurrency = 1");
    f.approve("fake");
    let report = f.run();
    let stats = &report.providers[0];
    assert_eq!(stats.failed, 3, "{report:?}");
    assert!(stats.stopped.is_some(), "{report:?}");
    // At most one more was started (and stopped at once) while the third timed out.
    assert!(f.fake_requests().len() <= 4, "{}", f.fake_requests().len());
}

/// Review P9: cancel stops a command that is running, not only the next file.
#[test]
fn cancel_interrupts_a_running_command() {
    archivist_core::home::isolate_for_tests();
    let mut f = fixture("comics", &comic());
    f.fake_provider("sleep", "timeout = 60");
    f.approve("fake");
    let cancel = AtomicBool::new(false);
    let start = std::time::Instant::now();
    let report = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(500));
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        f.library
            .providers_run_with(&f.env, &ProviderScope::Inbox, &NoProgress, &cancel)
            .unwrap()
    });
    assert!(
        start.elapsed() < std::time::Duration::from_secs(15),
        "{:?}",
        start.elapsed()
    );
    assert!(report.cancelled, "{report:?}");
}

/// Review X3: the PDF text excerpt is read by the PDF helper process, not parsed here
/// (a PDF that kills its reader used to kill the app on every look-up).
#[test]
fn pdf_text_excerpts_come_from_the_pdf_helper() {
    archivist_core::home::isolate_for_tests();
    let pdf = b"%PDF-1.4\n1 0 obj << /Type /Page >> endobj\n2 0 obj << /Type /Page >> endobj\n";
    let mut f = fixture(
        "ttrpg",
        &[
            ("a.pdf", pdf.to_vec()),
            ("crash.pdf", [&pdf[..], b"% x"].concat()),
        ],
    );
    f.fake_provider("tags", "concurrency = 1\nsend = { text_chars = 12 }");
    f.fake_response(r#"{"tags":[]}"#);
    f.approve("fake");
    // Without the helper: no excerpt.
    f.run();
    let texts = |f: &Fixture| -> Vec<(String, serde_json::Value)> {
        let mut out: Vec<_> = f
            .fake_requests()
            .iter()
            .map(|r| {
                (
                    r["name"].as_str().unwrap_or("").to_owned(),
                    r["text"].clone(),
                )
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    };
    assert!(
        texts(&f).iter().all(|(_, t)| t.is_null()),
        "{:?}",
        texts(&f)
    );

    // With it: the first pages' text, whitespace collapsed; a crash means no excerpt.
    fs::remove_file(f.state.path().join("requests.jsonl")).unwrap();
    f.library
        .set_renderer(Some(archivist_core::RenderConfig::new(
            env!("CARGO_BIN_EXE_archivist-fake-render"),
            "pdfium",
        )));
    f.fake_provider(
        "tags",
        "concurrency = 1\nsend = { text_chars = 12 }\nversion = \"2\"",
    );
    f.approve("fake");
    f.run();
    let got = texts(&f);
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0].1, "text page 1 ", "{got:?}");
    assert!(got[1].1.is_null(), "{got:?}");
}

// --- TMDB against a mock server -----------------------------------------------------

/// A 40×60 PNG.
fn poster_png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(40, 60)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

fn tmdb_server() -> Mock {
    serve_bytes(|req| {
        let query = param(&req.target, "query").unwrap_or_default();
        let body = match path_of(&req.target) {
            "/images/heat.jpg" | "/images/dark1.jpg" => {
                return (
                    200,
                    vec![("content-type", "image/png".to_owned())],
                    poster_png(),
                )
            }
            "/3/search/movie" if query == "Heat" => serde_json::json!({"results": [
                {"id": 1, "title": "Heat", "release_date": "1986-11-13", "popularity": 5.0},
                {"id": 949, "title": "Heat", "release_date": "1995-12-15", "popularity": 60.0}
            ]}),
            "/3/movie/949" => serde_json::json!({
                "title": "Heat", "release_date": "1995-12-15", "runtime": 170,
                "original_language": "en", "poster_path": "/heat.jpg",
                "genres": [{"name": "Crime"}, {"name": "Drama"}],
                "production_companies": [{"name": "Regency Enterprises"}],
                "belongs_to_collection": null,
                "credits": {
                    "cast": [{"name": "Al Pacino"}, {"name": "Robert De Niro"}],
                    "crew": [{"job": "Director", "name": "Michael Mann"},
                             {"job": "Editor", "name": "Dov Hoenig"}]
                },
                "release_dates": {"results": [
                    {"iso_3166_1": "DE", "release_dates": [{"certification": "16"}]},
                    {"iso_3166_1": "US", "release_dates": [{"certification": "R"}]}
                ]}
            }),
            "/3/search/tv" if query == "Dark" => serde_json::json!({"results": [
                {"id": 70523, "name": "Dark", "first_air_date": "2017-12-01", "popularity": 50.0}
            ]}),
            "/3/tv/70523" => serde_json::json!({
                "name": "Dark", "original_language": "de", "poster_path": "/dark.jpg",
                "genres": [{"name": "Sci-Fi & Fantasy"}], "networks": [{"name": "Netflix"}],
                "credits": {"cast": [{"name": "Louis Hofmann"}]},
                "content_ratings": {"results": [{"iso_3166_1": "US", "rating": "TV-MA"}]}
            }),
            "/3/tv/70523/season/1" => serde_json::json!({
                "poster_path": "/dark1.jpg",
                "episodes": [
                    {"episode_number": 1, "name": "Secrets", "air_date": "2017-12-01", "runtime": 51},
                    {"episode_number": 2, "name": "Lies", "air_date": "2017-12-01", "runtime": 44}
                ]
            }),
            _ => serde_json::json!({"results": []}),
        };
        (200, Vec::new(), json(body).into_bytes())
    })
}

fn tmdb_provider(f: &Fixture, origin: &str) {
    f.set_providers(&format!(
        "enabled = [\"tmdb\"]\n\n[providers.tmdb]\nkind = \"tmdb\"\nendpoint = \"{origin}\"\n"
    ));
}

const TMDB_KEY: &str = "0123456789abcdef0123456789abcdef";

fn tags_of(f: &Fixture, title: &str) -> Vec<String> {
    let page = f
        .library
        .catalog()
        .items_query(&Default::default(), None, 100)
        .unwrap();
    let item = page
        .items
        .iter()
        .find(|i| i.title == title)
        .unwrap_or_else(|| panic!("no {title}: {:?}", page.items));
    let mut tags: Vec<String> = f
        .library
        .catalog()
        .item_tags(&item.uid)
        .unwrap()
        .iter()
        .map(|t| format!("{}={}", t.facet, t.name))
        .collect();
    tags.sort();
    tags
}

#[test]
fn new_video_libraries_list_tmdb_which_does_nothing_until_allowed() {
    archivist_core::home::isolate_for_tests();
    for kind in ["movies", "tv"] {
        let mut f = fixture(kind, &[("Heat.1995.mkv", b"heat".to_vec())]);
        let info = f.info("tmdb");
        assert!(info.enabled && !info.approved && info.error.is_none());
        assert!(info.credential_required && !info.has_key);
        assert_eq!(info.origin.as_deref(), Some("https://api.themoviedb.org"));
        assert!(info.summary.contains("needs your TMDB API key"), "{info:?}");
        assert_eq!(f.run().not_approved, ["tmdb"]);
        f.approve("tmdb");
        let report = f.run();
        assert_eq!(
            report.missing_credential,
            [("tmdb".to_owned(), "needs your TMDB API key".to_owned())]
        );
    }
}

#[test]
fn tmdb_describes_a_movie_and_fetches_its_poster() {
    archivist_core::home::isolate_for_tests();
    let server = tmdb_server();
    let mut f = fixture(
        "movies",
        &[
            ("Heat.1995.1080p.mkv", b"heat".to_vec()),
            ("Unheard Of (2001).mkv", b"unheard".to_vec()),
        ],
    );
    tmdb_provider(&f, &server.origin);
    providers::set_key_in(f.secrets.as_ref(), &server.origin, TMDB_KEY).unwrap();
    f.approve("tmdb");
    let report = f.run();
    assert!(report.failures.is_empty(), "{report:?}");
    assert_eq!(report.providers[0].covers, 1, "{report:?}");
    f.library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    let tags = tags_of(&f, "Heat");
    for tag in [
        "genre=Crime",
        "director=Michael Mann",
        "cast=Al Pacino",
        "studio=Regency Enterprises",
        "age_rating=R",
    ] {
        assert!(tags.iter().any(|t| t == tag), "{tag} not in {tags:?}");
    }
    // Only the title is searched for; the file name never leaves.
    for request in server.requests() {
        assert!(!request.target.contains("mkv") && !request.target.contains("1080p"));
    }

    // A second run answers from the cache.
    let before = server.requests().len();
    f.run();
    assert_eq!(server.requests().len(), before);
}

/// Posters are announced while other files are still being asked about, and episodes of
/// a season share one download.
#[test]
fn posters_arrive_while_asking_and_are_downloaded_once() {
    use archivist_core::{ContentHash, ProviderPhase, ProviderProgress, ProviderSink};
    use std::sync::mpsc;
    archivist_core::home::isolate_for_tests();

    struct Covers {
        hashes: Mutex<Vec<ContentHash>>,
        phases: Mutex<Vec<ProviderPhase>>,
        first: Mutex<Option<mpsc::Sender<()>>>,
        announced: Mutex<mpsc::Receiver<()>>,
    }
    impl ProviderSink for Covers {
        fn progress(&self, update: ProviderProgress) {
            // The last question is not done before a poster was announced.
            let path = update.current_path.as_deref().unwrap_or_default();
            if update.phase == ProviderPhase::Asking && path.starts_with("Slow/") {
                self.announced
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .expect("a poster arrives while files are still being asked about");
            }
            self.phases.lock().unwrap().push(update.phase);
        }
        fn cover(&self, hash: &ContentHash) {
            self.hashes.lock().unwrap().push(*hash);
            if let Some(first) = self.first.lock().unwrap().take() {
                first.send(()).unwrap();
            }
        }
    }

    let server = serve_bytes(move |req| {
        let query = param(&req.target, "query").unwrap_or_default();
        let body = match path_of(&req.target) {
            "/images/dark1.jpg" => {
                return (
                    200,
                    vec![("content-type", "image/png".to_owned())],
                    poster_png(),
                )
            }
            "/3/search/tv" if query == "Dark" => serde_json::json!({"results": [
                {"id": 7, "name": "Dark", "first_air_date": "2017-12-01", "popularity": 50.0}
            ]}),
            "/3/tv/7" => serde_json::json!({"name": "Dark"}),
            "/3/tv/7/season/1" => serde_json::json!({
                "poster_path": "/dark1.jpg",
                "episodes": [
                    {"episode_number": 1, "name": "Secrets"},
                    {"episode_number": 2, "name": "Lies"},
                    {"episode_number": 3, "name": "Past and Present"}
                ]
            }),
            _ => serde_json::json!({"results": []}),
        };
        (200, Vec::new(), json(body).into_bytes())
    });
    let mut f = fixture(
        "tv",
        &[
            ("Dark/Season 1/Dark S01E01.mkv", b"one".to_vec()),
            ("Dark/Season 1/Dark S01E02.mkv", b"two".to_vec()),
            ("Dark/Season 1/Dark S01E03.mkv", b"three".to_vec()),
            ("Slow/Season 1/Slow S01E01.mkv", b"slow".to_vec()),
        ],
    );
    // One question at a time, so "Slow" is the last one.
    f.set_providers(&format!(
        "enabled = [\"tmdb\"]\n\n[providers.tmdb]\nkind = \"tmdb\"\nendpoint = \"{}\"\nconcurrency = 1\n",
        server.origin
    ));
    providers::set_key_in(f.secrets.as_ref(), &server.origin, TMDB_KEY).unwrap();
    f.approve("tmdb");
    let (first, announced) = mpsc::channel();
    let sink = Covers {
        hashes: Mutex::default(),
        phases: Mutex::default(),
        first: Mutex::new(Some(first)),
        announced: Mutex::new(announced),
    };
    let report = f
        .library
        .providers_run_with(&f.env, &ProviderScope::All, &sink, &AtomicBool::new(false))
        .unwrap();
    assert!(report.failures.is_empty(), "{report:?}");
    assert_eq!(report.providers[0].covers, 3, "{report:?}");
    let hashes = sink.hashes.into_inner().unwrap();
    let distinct: std::collections::HashSet<_> = hashes.iter().collect();
    assert_eq!((hashes.len(), distinct.len()), (3, 3));
    let downloads = server
        .requests()
        .iter()
        .filter(|r| r.target.starts_with("/images/"))
        .count();
    assert_eq!(downloads, 1, "the season's poster is downloaded once");
    // The questions report the progress first, covers only after them.
    let phases = sink.phases.into_inner().unwrap();
    let last_question = phases.iter().rposition(|p| *p == ProviderPhase::Asking);
    let first_cover = phases.iter().position(|p| *p == ProviderPhase::Covers);
    assert!(
        first_cover.is_none_or(|c| Some(c) > last_question),
        "{phases:?}"
    );
}

/// Asked about after it was filed, a movie gets its tags and poster and stays put.
#[test]
fn filed_items_get_tags_and_covers_but_keep_their_place() {
    archivist_core::home::isolate_for_tests();
    let server = tmdb_server();
    let mut f = fixture("movies", &[("Heat.1995.1080p.mkv", b"heat".to_vec())]);
    let cancel = AtomicBool::new(false);
    f.library.analyze(&NoProgress, &cancel).unwrap();
    // Named by its file alone: not sure, until the user says so.
    assert_eq!(
        f.library.catalog_mut().accept_all(HIGH_CONFIDENCE).unwrap(),
        0
    );
    assert_eq!(f.library.catalog_mut().accept_all(0.79).unwrap(), 1);
    let plan = f.library.plan(&PlanScope::All).unwrap();
    assert_eq!(plan.moves.len(), 1, "{plan:?}");
    let filed = f.dir.path().join(&plan.moves[0].to);
    f.library.apply(&plan, &NoProgress, &cancel).unwrap();
    assert!(filed.is_file());

    tmdb_provider(&f, &server.origin);
    providers::set_key_in(f.secrets.as_ref(), &server.origin, TMDB_KEY).unwrap();
    f.approve("tmdb");
    // Undecided items only: nothing to ask.
    assert_eq!(f.run().items, 0);
    let report = f
        .library
        .providers_run_with(&f.env, &ProviderScope::All, &NoProgress, &cancel)
        .unwrap();
    assert_eq!((report.items, report.answered), (1, 1), "{report:?}");
    assert_eq!(report.providers[0].covers, 1, "{report:?}");
    let tags = tags_of(&f, "Heat");
    assert!(tags.iter().any(|t| t == "genre=Crime"), "{tags:?}");
    // Not up for review again, and nothing to move.
    assert_eq!(f.run().items, 0);
    let again = f.library.plan(&PlanScope::All).unwrap();
    assert!(again.moves.is_empty(), "{:?}", again.moves);
    assert!(filed.is_file());
}

/// Look-ups do the same where files stay where they are.
#[test]
fn look_ups_work_where_files_stay() {
    archivist_core::home::isolate_for_tests();
    let server = tmdb_server();
    let mut f = fixture("movies", &[("Heat.1995.1080p.mkv", b"heat".to_vec())]);
    let mut config = f.library.config().clone();
    config.filing.mode = archivist_core::FilingMode::CatalogOnly;
    f.library.save_config(config).unwrap();
    tmdb_provider(&f, &server.origin);
    providers::set_key_in(f.secrets.as_ref(), &server.origin, TMDB_KEY).unwrap();
    f.approve("tmdb");
    let cancel = AtomicBool::new(false);
    let report = f
        .library
        .providers_run_with(&f.env, &ProviderScope::All, &NoProgress, &cancel)
        .unwrap();
    assert_eq!(
        (report.answered, report.providers[0].covers),
        (1, 1),
        "{report:?}"
    );
    let tags = tags_of(&f, "Heat");
    assert!(tags.iter().any(|t| t == "genre=Crime"), "{tags:?}");
}

#[test]
fn tmdb_names_episodes_and_asks_about_the_show_once() {
    archivist_core::home::isolate_for_tests();
    let server = tmdb_server();
    let mut f = fixture(
        "tv",
        &[
            ("Dark/Season 1/Dark S01E01.mkv", b"one".to_vec()),
            ("Dark/Season 1/Dark S01E02.mkv", b"two".to_vec()),
        ],
    );
    tmdb_provider(&f, &server.origin);
    providers::set_key_in(f.secrets.as_ref(), &server.origin, TMDB_KEY).unwrap();
    f.approve("tmdb");
    let report = f.run();
    assert!(report.failures.is_empty(), "{report:?}");
    f.library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    let tags = tags_of(&f, "Dark S01E02 - Lies");
    for tag in ["network=Netflix", "genre=Fantasy", "age_rating=TV-MA"] {
        assert!(tags.iter().any(|t| t == tag), "{tag} not in {tags:?}");
    }
    tags_of(&f, "Dark S01E01 - Secrets");
}

#[test]
fn tmdb_keys_never_appear_in_errors() {
    archivist_core::home::isolate_for_tests();
    let server = serve(|req| (401, Vec::new(), format!("bad key in {}", req.target)));
    let mut f = fixture("movies", &[("Heat.1995.mkv", b"heat".to_vec())]);
    tmdb_provider(&f, &server.origin);
    providers::set_key_in(f.secrets.as_ref(), &server.origin, TMDB_KEY).unwrap();
    f.approve("tmdb");
    let report = f.run();
    assert_eq!(report.providers[0].failed, 1, "{report:?}");
    assert!(!format!("{report:?}").contains(TMDB_KEY), "{report:?}");
}

/// Shows whose folder doesn't spell the title like TMDB: another spelling, another
/// title or a country finds them, a different show of a similar name doesn't.
#[test]
fn tmdb_finds_shows_by_other_spellings_and_titles() {
    archivist_core::home::isolate_for_tests();
    let server = serve_bytes(|req| {
        let query = param(&req.target, "query").unwrap_or_default();
        let show = |id: u32, name: &str, country: &str, popularity: f64| {
            serde_json::json!({"id": id, "name": name, "original_name": name,
                "origin_country": [country], "first_air_date": "2005-01-01", "popularity": popularity})
        };
        let found = |shows: Vec<serde_json::Value>| serde_json::json!({ "results": shows });
        let path = path_of(&req.target);
        let body = match path {
            "/3/search/tv" => match query.as_str() {
                // Not found the way the folder has it.
                "Kevin Can Fuck Himself" => {
                    found(vec![show(1, "Kevin Can F**K Himself", "US", 9.0)])
                }
                "Wickie" => found(vec![show(2, "Vicky the Viking", "JP", 9.0)]),
                "The Office" => found(vec![
                    show(3, "The Office", "US", 99.0),
                    show(4, "The Office", "GB", 9.0),
                ]),
                q if q.contains("Angels of Death") => {
                    found(vec![show(5, "Angels of Death", "JP", 9.0)])
                }
                _ => found(vec![]),
            },
            "/3/tv/2" if req.target.contains("alternative_titles") => serde_json::json!({
                "name": "Vicky the Viking",
                "alternative_titles": {"results": [{"iso_3166_1": "DE", "title": "Wickie"}]}
            }),
            _ => match path
                .strip_prefix("/3/tv/")
                .map(|p| p.split('/').collect::<Vec<_>>())
            {
                Some(p) if p.len() == 1 => serde_json::json!({
                    "name": format!("TMDB show {}", p[0]), "networks": [{"name": format!("Network {}", p[0])}]
                }),
                Some(_) => {
                    serde_json::json!({"episodes": [{"episode_number": 1, "name": "Pilot"}]})
                }
                None => serde_json::json!({}),
            },
        };
        (200, Vec::new(), json(body).into_bytes())
    });
    let mut f = fixture(
        "tv",
        &[
            (
                "Kevin Can F_ck Himself/Kevin.Can.Fuck.Himself.S01.1080p.WEBRip.x264-LESS/Kevin.Can.Fuck.Himself.S01E01.1080p.WEBRip.x264-LESS.mkv",
                b"kevin".to_vec(),
            ),
            (
                "Kevin Can F_ck Himself/Season 2/Kevin.Can.Fuck.Himself.S02E01.mkv",
                b"folder".to_vec(),
            ),
            ("Wickie/Wickie - S01E01.mp4", b"wickie".to_vec()),
            ("The Office (UK)/Season 1/The Office S01E01.mkv", b"office".to_vec()),
            (
                "Warhammer 40K Angels of Death/Season 1/Angels of Death - S01E01.mkv",
                b"warhammer".to_vec(),
            ),
        ],
    );
    tmdb_provider(&f, &server.origin);
    providers::set_key_in(f.secrets.as_ref(), &server.origin, TMDB_KEY).unwrap();
    f.approve("tmdb");
    let report = f.run();
    assert!(report.failures.is_empty(), "{report:?}");
    assert_eq!((report.items, report.answered), (5, 4), "{report:?}");
    let answer = |f: &Fixture, bytes: &[u8]| -> String {
        catalog_of(f)
            .query_row(
                "SELECT response FROM provider_cache WHERE hash = ?1",
                [archivist_core::ContentHash::parse(&blake3::hash(bytes).to_hex()).unwrap()],
                |r| r.get(0),
            )
            .unwrap()
    };
    // The right show each time, under the name the library has for it.
    for (bytes, name, id) in [
        (&b"kevin"[..], "Kevin Can Fuck Himself", 1),
        (b"folder", "Kevin Can F_ck Himself", 1),
        (b"wickie", "Wickie", 2),
        (b"office", "The Office (UK)", 4),
    ] {
        let answer = answer(&f, bytes);
        assert!(answer.contains(&format!("\"{name}\"")), "{answer}");
        assert!(answer.contains(&format!("Network {id}")), "{answer}");
        assert!(
            answer.contains("Pilot") && !answer.contains("TMDB show"),
            "{answer}"
        );
    }
    assert!(!answer(&f, b"warhammer").contains("Network"));

    // Nothing new to ask: the "don't know" is remembered too.
    let asked = |f: &mut Fixture| f.run().providers[0].asked;
    assert_eq!(asked(&mut f), 0);
    // A "don't know" an earlier version saved is asked again, an answer isn't.
    let changed = catalog_of(&f)
        .execute(
            "UPDATE provider_cache SET config = substr(config, 1, instr(config, '|m') - 1)
             WHERE config LIKE '%|m%'",
            [],
        )
        .unwrap();
    assert_eq!(changed, 1);
    assert_eq!(asked(&mut f), 1);
}

/// The library's catalog file, opened beside it.
fn catalog_of(f: &Fixture) -> rusqlite::Connection {
    rusqlite::Connection::open(f.dir.path().join(".archivist/catalog.sqlite3")).unwrap()
}

/// `James Bond GoldenEye` is GoldenEye, because TMDB has it in that collection.
#[test]
fn tmdb_finds_a_movie_named_with_its_series() {
    archivist_core::home::isolate_for_tests();
    let server = serve_bytes(|req| {
        let query = param(&req.target, "query").unwrap_or_default();
        let movie = |id: u32, title: &str| serde_json::json!({"id": id, "title": title, "release_date": "1995-11-16", "popularity": 9.0});
        let body = match path_of(&req.target) {
            "/3/search/movie" if query == "GoldenEye" => serde_json::json!({
                "results": [movie(9, "The Goldeneye Story"), movie(710, "GoldenEye")]
            }),
            "/3/search/movie" if query == "Heat" => {
                serde_json::json!({ "results": [movie(949, "Heat")] })
            }
            "/3/movie/710" => serde_json::json!({
                "title": "GoldenEye", "release_date": "1995-11-16",
                "belongs_to_collection": {"name": "James Bond Collection"}
            }),
            "/3/movie/949" => serde_json::json!({"title": "Heat", "release_date": "1995-12-15"}),
            _ => serde_json::json!({ "results": [] }),
        };
        (200, Vec::new(), json(body).into_bytes())
    });
    let mut f = fixture(
        "movies",
        &[
            ("James Bond GoldenEye (1995).mkv", b"bond".to_vec()),
            // In no collection: "Miami" stays unexplained.
            ("Miami Heat (1995).mkv", b"miami".to_vec()),
        ],
    );
    tmdb_provider(&f, &server.origin);
    providers::set_key_in(f.secrets.as_ref(), &server.origin, TMDB_KEY).unwrap();
    f.approve("tmdb");
    let report = f.run();
    assert!(report.failures.is_empty(), "{report:?}");
    assert_eq!((report.items, report.answered), (2, 1), "{report:?}");
    let answer: String = catalog_of(&f)
        .query_row(
            "SELECT response FROM provider_cache WHERE response LIKE '%James Bond Collection%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(answer.contains("\"GoldenEye (1995)\""), "{answer}");
}

// --- Models are asked last ----------------------------------------------------------

/// A model that knows files by a part of their path: `(part, answer)`.
fn model_server(answers: &'static [(&'static str, &'static str)]) -> Mock {
    serve(move |req| {
        let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
        let request: serde_json::Value =
            serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        let path = request["path"].as_str().unwrap();
        let answer = answers.iter().find(|(part, _)| path.contains(part));
        let (status, body) = chat(answer.map_or("{\"tags\": []}", |(_, a)| a));
        (status, Vec::new(), body)
    })
}

/// `service` and a model, both allowed; the model is listed first, which must not matter.
fn with_model(f: &Fixture, service: &str, origin: &str, model: &Mock) {
    f.set_providers(&format!(
        "enabled = [\"llm\", \"{service}\"]\n\n[providers.{service}]\nkind = \"{service}\"\nendpoint = \"{origin}\"\n\n[providers.llm]\nkind = \"llm\"\nendpoint = \"{}/v1\"\nmodel = \"m\"\n",
        model.origin
    ));
    f.approve(service);
    f.approve("llm");
}

/// Values `source` gives `key`, over all files.
fn said(f: &Fixture, source: &str, key: &str) -> Vec<String> {
    catalog_of(f)
        .prepare("SELECT value FROM signals WHERE source = ?1 AND key = ?2 ORDER BY value")
        .unwrap()
        .query_map([source, key], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn a_model_names_the_movies_tmdb_does_not_know() {
    archivist_core::home::isolate_for_tests();
    let tmdb = tmdb_server();
    let model = model_server(&[
        (
            "Hitze",
            r#"{"tags": [{"type": "movie", "value": "Heat (1995)", "confidence": 0.9},
                         {"type": "genre", "value": "Invented", "confidence": 0.9}]}"#,
        ),
        (
            "Home Video",
            r#"{"tags": [{"type": "movie", "value": "Our Holidays (2001)", "confidence": 0.8}]}"#,
        ),
    ]);
    let mut f = fixture(
        "movies",
        &[
            ("Heat (1995).mkv", b"heat".to_vec()),
            ("Hitze in LA (1995).mkv", b"hitze".to_vec()),
            ("Home Video 7.mkv", b"home".to_vec()),
        ],
    );
    providers::set_key_in(f.secrets.as_ref(), &tmdb.origin, TMDB_KEY).unwrap();
    with_model(&f, "tmdb", &tmdb.origin, &model);
    let report = f.run();
    assert!(report.failures.is_empty(), "{report:?}");
    assert_eq!((report.items, report.answered), (3, 3), "{report:?}");
    // One entry per look-up, and Heat was no question for the model.
    assert_eq!(report.providers.len(), 2, "{report:?}");
    let asked: Vec<String> = model.requests().iter().map(|r| r.body.clone()).collect();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(!asked.iter().any(|b| b.contains("Heat (1995).mkv")));

    // TMDB's facts for both Heats, none of the model's; its own word where TMDB has none.
    assert_eq!(said(&f, "provider:tmdb", "director").len(), 2);
    assert_eq!(said(&f, "provider:llm", "movie"), ["Our Holidays (2001)"]);
    assert!(said(&f, "provider:llm", "genre").is_empty());

    // The movie TMDB knows by the name of its file needs no review; the one a model had to
    // name first does.
    let analysis = report.analysis.as_ref().unwrap();
    assert_eq!((analysis.matched, analysis.suggestions), (1, 2));

    // Saved as TMDB's answer: neither is asked again.
    let before = (tmdb.requests().len(), model.requests().len());
    let again = f.run();
    assert_eq!((again.answered, again.touched), (2, 0), "{again:?}");
    assert_eq!((tmdb.requests().len(), model.requests().len()), before);
    assert_eq!(said(&f, "provider:tmdb", "director").len(), 2);
}

#[test]
fn a_model_is_asked_once_per_show() {
    archivist_core::home::isolate_for_tests();
    let tmdb = tmdb_server();
    let model = model_server(&[(
        "DRK",
        r#"{"tags": [{"type": "show", "value": "Dark", "confidence": 0.9},
                     {"type": "season", "value": "Season 09", "confidence": 0.9}],
            "fields": {"episode_title": "Wrong", "episode": 9}}"#,
    )]);
    let mut f = fixture(
        "tv",
        &[
            ("DRK/Season 1/DRK.S01E01.mkv", b"one".to_vec()),
            ("DRK/Season 1/DRK.S01E02.mkv", b"two".to_vec()),
        ],
    );
    providers::set_key_in(f.secrets.as_ref(), &tmdb.origin, TMDB_KEY).unwrap();
    with_model(&f, "tmdb", &tmdb.origin, &model);
    let report = f.run();
    assert!(report.failures.is_empty(), "{report:?}");
    assert_eq!(model.requests().len(), 1);
    // The episode numbers are the files' own; so is the show's name.
    assert_eq!(
        said(&f, "provider:tmdb", "episode_title"),
        ["Lies", "Secrets"]
    );
    assert_eq!(said(&f, "provider:tmdb", "show"), ["DRK", "DRK"]);
    assert!(said(&f, "provider:llm", "episode_title").is_empty());
}

#[test]
fn a_model_is_not_asked_when_the_service_fails() {
    archivist_core::home::isolate_for_tests();
    let down = mock(vec![(500, "{}".into())]);
    let model = model_server(&[]);
    let mut f = fixture("movies", &[("Heat (1995).mkv", b"heat".to_vec())]);
    providers::set_key_in(f.secrets.as_ref(), &down.origin, TMDB_KEY).unwrap();
    with_model(&f, "tmdb", &down.origin, &model);
    let report = f.run();
    assert_eq!(report.failures.len(), 1, "{report:?}");
    assert!(model.requests().is_empty());
}

#[test]
fn a_model_names_the_series_metron_does_not_know() {
    archivist_core::home::isolate_for_tests();
    let metron = metron_server();
    let model = model_server(&[(
        "Btmn",
        r#"{"tags": [{"type": "publisher", "value": "DC Comics", "confidence": 0.9},
                     {"type": "series", "value": "Batman (2016)", "confidence": 0.9}],
            "fields": {"issue": 77}}"#,
    )]);
    let mut f = comics_fixture(&[
        "Btmn 001 (2016).cbz",
        "Btmn 002 (2016).cbz",
        "Batman 003 (2016).cbz",
    ]);
    providers::set_login_in(f.secrets.as_ref(), &metron.origin, "me", "pw").unwrap();
    with_model(&f, "metron", &metron.origin, &model);
    let report = f.run();
    assert!(report.failures.is_empty(), "{report:?}");
    assert_eq!(model.requests().len(), 1);
    assert_eq!(said(&f, "provider:metron", "issue"), ["1", "2", "3"]);
    assert!(said(&f, "provider:llm", "series").is_empty());
}

#[test]
fn a_model_names_the_books_open_library_does_not_know() {
    archivist_core::home::isolate_for_tests();
    let library = serve(|req| {
        let title = param(&req.target, "title").unwrap_or_default();
        let docs = if path_of(&req.target) == "/search.json" && title.starts_with("Guards") {
            serde_json::json!([{ "title": "Guards! Guards!", "author_name": ["Terry Pratchett"],
                                 "first_publish_year": 1989 }])
        } else {
            serde_json::json!([])
        };
        (200, Vec::new(), json(serde_json::json!({ "docs": docs })))
    });
    let model = model_server(&[(
        "tp08",
        r#"{"tags": [{"type": "author", "value": "Terry Pratchett", "confidence": 0.9},
                     {"type": "series", "value": "Discworld", "confidence": 0.9}],
            "fields": {"title": "Guards! Guards!", "year": 1801}}"#,
    )]);
    let mut f = fixture("books", &[("tp08.epub", epub_with_isbn(""))]);
    with_model(&f, "openlibrary", &library.origin, &model);
    let report = f.run();
    assert!(report.failures.is_empty(), "{report:?}");
    assert_eq!(model.requests().len(), 1);
    assert_eq!(said(&f, "provider:openlibrary", "year"), ["1989"]);
    // Open Library's search names no series: the model's stays, its year doesn't.
    assert_eq!(said(&f, "provider:llm", "series"), ["Discworld"]);
    assert!(said(&f, "provider:llm", "year").is_empty());
}

#[test]
fn a_model_is_asked_about_game_books_archivist_is_not_sure_about() {
    archivist_core::home::isolate_for_tests();
    let model = model_server(&[(
        "scan0001",
        r#"{"tags": [{"type": "system", "value": "Pathfinder", "confidence": 0.9}]}"#,
    )]);
    let mut f = fixture(
        "ttrpg",
        &[
            ("scan0001.pdf", b"one".to_vec()),
            ("filed.pdf", b"two".to_vec()),
        ],
    );
    place(
        &mut f,
        "filed.pdf",
        &["D&D", "5e", "Adventure", "Curse of Strahd"],
    );
    llm_provider(&f, &model.origin, "");
    f.approve("llm");
    f.library
        .providers_run_with(
            &f.env,
            &ProviderScope::All,
            &NoProgress,
            &AtomicBool::new(false),
        )
        .unwrap();
    let asked = model.requests();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].body.contains("scan0001.pdf"));
    assert_eq!(said(&f, "provider:llm", "system"), ["Pathfinder"]);
}
