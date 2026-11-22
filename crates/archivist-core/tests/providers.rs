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
            let (status, extra, reply) = handler(&recorded);
            log.lock().unwrap().push(recorded);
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
Content-Type: application/json
{extra}Content-Length: {}
Connection: close

{reply}",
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
        ["series name, issue number, year and publisher"]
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
        "Sends series name, issue number, year and publisher to metron.cloud (needs your Metron login)."
    );
    let cv = &infos[1];
    assert_eq!(cv.credential, providers::Credential::ApiKey);
    assert_eq!(
        cv.summary,
        "Sends series name, issue number, year and publisher to comicvine.gamespot.com (needs your ComicVine API key)."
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
    conn.execute(
        "UPDATE suggestions SET leaf_node = NULL, confidence = 0.99, missing = NULL",
        [],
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
