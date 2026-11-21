//! Tag providers (design §7, milestone M7; review D1): consent per machine, command,
//! LLM and Open Library providers against fakes, the cache, and provider tags ending
//! up as reviewable suggestions with capped confidence.

use archivist_core::{
    providers::{self, Approvals, MemorySecrets, SecretStore},
    Library, NoProgress, ProviderEnv, ProviderReport, ProviderScope, HIGH_CONFIDENCE,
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
fn provider_tags_naming_confirmed_nodes_count_fully() {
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
    let confirmed = f.only_suggestion().confidence;
    assert!(confirmed >= HIGH_CONFIDENCE, "{confirmed}");

    // The same answer for a library without Saga is capped.
    let mut g = fixture("comics", &comic());
    g.fake_provider("tags", "");
    g.fake_response(SAGA);
    g.approve("fake");
    g.run();
    let unknown = g.only_suggestion().confidence;
    assert!(unknown < HIGH_CONFIDENCE, "{unknown}");
    assert!(confirmed > unknown + 0.02, "{confirmed} vs {unknown}");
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
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    std::thread::spawn(move || {
        for (n, stream) in listener.incoming().enumerate() {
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
            log.lock().unwrap().push(Recorded {
                target,
                headers,
                body: String::from_utf8_lossy(&body).into_owned(),
            });
            let (status, reply) = &replies[n.min(replies.len() - 1)];
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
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
    assert!(providers::has_key_in(f.secrets.as_ref(), &trusted.origin).unwrap());
    assert!(!providers::has_key_in(f.secrets.as_ref(), &other.origin).unwrap());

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

    providers::clear_key_in(f.secrets.as_ref(), &trusted.origin).unwrap();
    assert!(f.secrets.get(&trusted.origin).unwrap().is_none());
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
    assert!(!providers::auto(&f.library));
    f.set_providers("auto = true\n");
    assert!(providers::auto(&f.library));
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
    assert_eq!(env["PYTHONSAFEPATH"], "1");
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
