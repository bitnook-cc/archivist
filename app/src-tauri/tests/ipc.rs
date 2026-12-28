//! End-to-end tests through Tauri's IPC layer (mock runtime): command names, camelCase
//! arguments, JSON shapes and `scan://progress` events, as the webview sees them.

use archivist_app_lib::testing::{
    allow, confirm_lookups, confirm_prompts, heartbeat_now, hold_scans, hold_state,
    navigation_allowed, open_error, provider_env, reader_get, thumb_get, with_commands, OpenLog,
    RecentStore, CHANGED_EVENT, INDEX_EVENT, PLAN_EVENT, PROVIDERS_EVENT, SCAN_EVENT,
    SUGGESTED_EVENT, TAKEN_OVER_EVENT, THUMBS_PROGRESS, THUMBS_READY,
};
use serde_json::{json, Value};
use std::{
    fs,
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};
use tauri::{
    ipc::{CallbackFn, InvokeBody},
    test::{get_ipc_response, mock_builder, mock_context, noop_assets, MockRuntime, INVOKE_KEY},
    webview::InvokeRequest,
    App, Listener, Manager, WebviewWindow, WebviewWindowBuilder,
};

struct Harness {
    app: App<MockRuntime>,
    webview: WebviewWindow<MockRuntime>,
    events: mpsc::Receiver<Value>,
    plan_events: mpsc::Receiver<Value>,
    thumb_events: mpsc::Receiver<Value>,
    thumb_progress: mpsc::Receiver<Value>,
    provider_events: mpsc::Receiver<Value>,
    changed_events: mpsc::Receiver<Value>,
    suggested_events: mpsc::Receiver<Value>,
}

/// Tests that hold scans (a process-wide switch) run one at a time.
static HOLD: Mutex<()> = Mutex::new(());

/// Holds scans while alive.
struct Held<'a>(#[allow(dead_code)] std::sync::MutexGuard<'a, ()>);

fn hold() -> Held<'static> {
    let guard = HOLD.lock().unwrap_or_else(|e| e.into_inner());
    hold_scans(true);
    Held(guard)
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        hold_scans(false);
    }
}

impl Harness {
    fn new(config_dir: &std::path::Path) -> Harness {
        let app = with_commands(mock_builder())
            .build(mock_context(noop_assets()))
            .unwrap();
        archivist_core::home::isolate_for_tests();
        app.manage(RecentStore::in_dir(config_dir));
        app.manage(OpenLog::default());
        let listen = |name: &str| {
            let (tx, rx) = mpsc::channel();
            let tx = Mutex::new(tx);
            app.listen_any(name, move |e| {
                let _ = tx
                    .lock()
                    .unwrap()
                    .send(serde_json::from_str(e.payload()).unwrap());
            });
            rx
        };
        let events = listen(SCAN_EVENT);
        let plan_events = listen(PLAN_EVENT);
        let thumb_events = listen(THUMBS_READY);
        let thumb_progress = listen(THUMBS_PROGRESS);
        let provider_events = listen(PROVIDERS_EVENT);
        let changed_events = listen(CHANGED_EVENT);
        let suggested_events = listen(SUGGESTED_EVENT);
        let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Harness {
            app,
            webview,
            events,
            plan_events,
            thumb_events,
            thumb_progress,
            provider_events,
            changed_events,
            suggested_events,
        }
    }

    /// Treat `path` as picked in the folder dialog; returns it as a string.
    fn pick(&self, path: &std::path::Path) -> String {
        allow(&self.app, path.to_owned());
        path.to_string_lossy().into_owned()
    }

    /// Create a library at `root` (picked), organizing on, and wait for its first scan.
    fn create(&self, root: &std::path::Path, kind: &str) -> Value {
        self.create_with(root, kind, true)
    }

    /// Create a library at `root` (picked) and wait for its first scan.
    fn create_with(&self, root: &std::path::Path, kind: &str, organize: bool) -> Value {
        let root_s = self.pick(root);
        let info = self.ok(
            "library_create",
            json!({ "root": root_s, "name": "Lib", "kind": kind, "organize": organize }),
        );
        let events = self.wait_scan();
        assert_eq!(events.last().unwrap()["phase"], "done", "{events:?}");
        info
    }

    /// Files opened or revealed so far.
    fn opened(&self) -> Vec<(bool, std::path::PathBuf)> {
        self.app.state::<OpenLog>().0.lock().unwrap().clone()
    }

    /// No scan event arrives within a short while.
    fn quiet(&self) -> bool {
        self.events
            .recv_timeout(Duration::from_millis(300))
            .is_err()
    }

    /// Look-up events until the terminal one.
    fn wait_providers(&self) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let e = self
                .provider_events
                .recv_timeout(Duration::from_secs(30))
                .expect("providers event");
            let phase = e["phase"].as_str().unwrap().to_owned();
            seen.push(e);
            if ["done", "cancelled", "error"].contains(&phase.as_str()) {
                return seen;
            }
        }
    }

    /// The suggestions followed the last placement (in the background).
    fn wait_suggested(&self) {
        self.suggested_events
            .recv_timeout(Duration::from_secs(30))
            .expect("suggested event");
    }

    /// Plan events until the terminal one.
    fn wait_plan(&self) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let e = self
                .plan_events
                .recv_timeout(Duration::from_secs(30))
                .expect("plan event");
            let phase = e["phase"].as_str().unwrap().to_owned();
            seen.push(e);
            if ["done", "cancelled", "error"].contains(&phase.as_str()) {
                return seen;
            }
        }
    }

    fn call(&self, cmd: &str, args: Value) -> Result<Value, Value> {
        get_ipc_response(
            &self.webview,
            InvokeRequest {
                cmd: cmd.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                // The app's own origin differs per platform; IPC permissions only
                // apply to calls coming from it.
                url: if cfg!(windows) {
                    "http://tauri.localhost"
                } else {
                    "tauri://localhost"
                }
                .parse()
                .unwrap(),
                body: InvokeBody::Json(args),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        )
        .map(|body| body.deserialize::<Value>().unwrap())
    }

    fn ok(&self, cmd: &str, args: Value) -> Value {
        self.call(cmd, args)
            .unwrap_or_else(|e| panic!("{cmd} failed: {e}"))
    }

    /// Wait for the terminal scan event, returning all events seen.
    fn wait_scan(&self) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let e = self
                .events
                .recv_timeout(Duration::from_secs(30))
                .expect("scan event");
            let phase = e["phase"].as_str().unwrap().to_owned();
            seen.push(e);
            if ["done", "cancelled", "error"].contains(&phase.as_str()) {
                return seen;
            }
        }
    }
}

fn fixture(root: &std::path::Path) {
    let dirs = [
        "Image/Saga",
        "Marvel/Spider-Man (2018)",
        "Downloads/new",
        "Docs",
    ];
    for d in dirs {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    let mut n = 0u8;
    let mut file = |rel: String, len: usize| {
        n = n.wrapping_add(1);
        let bytes: Vec<u8> = (0..len).map(|i| (i as u8) ^ n).collect();
        fs::write(root.join(rel), bytes).unwrap();
    };
    for i in 1..=9 {
        file(format!("Image/Saga/Saga v0{i}.cbz"), 2000 + i * 10);
    }
    for i in 1..=8 {
        file(
            format!("Marvel/Spider-Man (2018)/Spider-Man #{i}.cbz"),
            1500 + i,
        );
    }
    for t in [
        "Batman Year One",
        "Watchmen",
        "Sandman v01",
        "Invincible v03",
    ] {
        file(format!("Downloads/new/{t}.cbz"), 1800 + t.len());
    }
    for t in ["Players Handbook", "Monster Manual", "Lettering Guide"] {
        file(format!("Docs/{t}.pdf"), 900 + t.len());
    }
    fs::copy(
        root.join("Image/Saga/Saga v01.cbz"),
        root.join("Downloads/saga_v01_copy.cbz"),
    )
    .unwrap();
    fs::write(root.join("Docs/readme.txt"), "not included").unwrap();
}

#[test]
fn create_scan_browse_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Test Comics");
    fs::create_dir_all(&root).unwrap();
    fixture(&root);
    let h = Harness::new(&tmp.path().join("config"));
    // Only folders picked in the native dialog (or on the recent list) are accepted.
    let root_s = root.to_string_lossy().to_string();
    assert_eq!(
        h.call(
            "library_create",
            json!({ "root": root_s, "name": "Test Comics", "kind": "comics" })
        )
        .unwrap_err(),
        json!("Please choose the folder again.")
    );
    let root_s = h.pick(&root);

    assert_eq!(
        h.call("library_stats", json!({})).unwrap_err(),
        json!("No library is open")
    );
    assert!(h.ok("presets", json!({})).as_array().unwrap().len() >= 3);

    // Create → the first scan starts by itself (scan_start meanwhile is a no-op).
    let info = h.ok(
        "library_create",
        json!({ "root": root_s, "name": "Test Comics", "kind": "comics", "organize": true }),
    );
    assert_eq!(info["levels"], json!(["publisher", "series"]));
    assert!(info["warnings"].is_array());
    h.ok("scan_start", json!({}));
    let events = h.wait_scan();
    assert!(h.quiet(), "one scan, one terminal event");
    let done = events.last().unwrap();
    // A finished scan stays answerable (S18: the webview may have missed the event), and
    // every event names the library opening it belongs to (S13).
    assert_eq!(&h.ok("scan_status", json!({})), done);
    assert!(events.iter().all(|e| e["session"] == info["session"]));
    assert_eq!(done["phase"], "done", "{events:?}");
    assert_eq!(done["newItems"], 24); // 25 files, one duplicate, .txt excluded
    assert!(events.iter().any(|e| e["phase"] == "walking"));
    // The scan is followed by analysis, reported through the same event.
    assert!(events
        .iter()
        .any(|e| e["phase"] == "analyzing" && e["step"] == "resolving"));
    let review = done["needsReview"].as_u64().unwrap();
    assert!(review > 0, "{done}");

    let stats = h.ok("library_stats", json!({}));
    assert_eq!(stats["all"], 24);
    assert_eq!(stats["review"], review);
    assert_eq!(stats["accepted"], 0);
    assert_eq!(
        stats["review"].as_u64().unwrap() + stats["unsorted"].as_u64().unwrap(),
        24
    );
    assert_eq!(stats["duplicates"], 1);
    assert_eq!(stats["missing"], 0);

    // Paged listing with an opaque cursor and a stable total.
    let first = h.ok(
        "items_query",
        json!({ "query": { "list": "all", "limit": 10 } }),
    );
    assert_eq!(first["total"], 24);
    assert_eq!(first["items"].as_array().unwrap().len(), 10);
    let cursor = first["nextCursor"].as_str().unwrap();
    let second = h.ok(
        "items_query",
        json!({ "query": { "list": "all", "limit": 10, "cursor": cursor } }),
    );
    assert_eq!(second["total"], 24);
    assert_ne!(second["items"][0]["uid"], first["items"][0]["uid"]);

    // Search, smart lists, sorts.
    let saga = h.ok("items_query", json!({ "query": { "search": "saga" } }));
    assert_eq!(saga["total"], 9);
    let dup = h.ok("items_query", json!({ "query": { "list": "duplicates" } }));
    assert_eq!(dup["total"], 1);
    let summary = &dup["items"][0];
    assert_eq!(summary["duplicate"], true);
    assert_eq!(summary["fileCount"], 1);
    assert_eq!(summary["status"], "proposed");
    assert_eq!(summary["path"][1]["name"], "Saga", "{summary}");
    let by_size = h.ok(
        "items_query",
        json!({ "query": { "sort": "size", "limit": 3 } }),
    );
    assert_eq!(by_size["total"], 24);
    assert!(by_size["nextCursor"].is_string());
    let added = h.ok(
        "items_query",
        json!({ "query": { "sort": "added", "place": [] } }),
    );
    assert_eq!(added["total"], 24);

    // Inspector shape: both copies of the duplicate, with b3 hashes.
    let item = h.ok("item_get", json!({ "uid": summary["uid"] }));
    let files = item["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert!(files[0]["hash"].as_str().unwrap().starts_with("b3:"));
    assert!(files[0]["mediaType"].is_string());
    assert_eq!(files[0]["state"], "present");
    assert!(item["signals"][0]["text"].is_string(), "{item}");

    // reveal/open path validation (refusals happen before the opener is involved).
    for bad in [
        "../outside.pdf",
        ".archivist/library.toml",
        ".ARCHIVIST/library.toml",
        "Docs/readme.txt",
        "Docs/nope.pdf",
    ] {
        assert!(
            h.call("reveal_path", json!({ "path": bad })).is_err(),
            "{bad}"
        );
    }
    assert!(h.opened().is_empty());
    h.ok("reveal_path", json!({ "path": "Image/Saga/Saga v01.cbz" }));
    h.ok("open_path", json!({ "path": "Docs/Monster Manual.pdf" }));
    let opened = h.opened();
    assert_eq!(opened.len(), 2);
    assert!(opened[0].0 && !opened[1].0);
    assert!(opened.iter().all(|(_, p)| p.is_file()), "{opened:?}");

    // Nothing is accepted yet, so there is nothing to organize.
    assert_eq!(h.ok("history_list", json!({})), json!([]));
    assert_eq!(h.ok("journal_pending", json!({})), json!([]));
    let plan = h.ok("plan_build", json!({}));
    assert_eq!(plan["groups"], json!([]));
    assert_eq!(plan["ready"], 0);
    assert_eq!(
        h.call("plan_apply", json!({ "planId": "nope", "exclude": [] }))
            .unwrap_err(),
        json!("This preview is out of date. Please review it again.")
    );
    assert!(h.call("plan_undo", json!({ "historyId": "nope" })).is_err());

    // Settings round trip (applied to the open library in place).
    let mut settings = h.ok("settings_get", json!({}));
    assert_eq!(settings["filingMode"], "move");
    settings["name"] = json!("Renamed Comics");
    settings["ignore"] = json!(["**/Docs/**"]);
    settings["filingMode"] = json!("catalog-only");
    let info = h.ok("settings_save", json!({ "settings": settings }));
    assert_eq!(info["name"], "Renamed Comics");
    assert_eq!(
        h.ok("settings_get", json!({}))["filingMode"],
        "catalog-only"
    );
    settings["ignore"] = json!(["a["]);
    assert!(h
        .call("settings_save", json!({ "settings": settings }))
        .is_err());

    // Rescan honours the new ignore rule (the Docs files are excluded; whether they
    // then count as missing is the core's C5).
    h.ok("scan_start", json!({}));
    assert_eq!(h.wait_scan().last().unwrap()["phase"], "done");
    let missing = h.ok("library_stats", json!({}))["missing"]
        .as_u64()
        .unwrap();
    assert!(missing == 3 || missing == 0, "{missing}");

    // Close, then the recent list shows it with its item count; reopen from a subfolder.
    h.ok("library_close", json!({}));
    assert!(h.call("items_query", json!({ "query": {} })).is_err());
    let recent = h.ok("library_recent", json!({}));
    assert_eq!(recent[0]["name"], "Renamed Comics");
    // The three Docs items are excluded by the ignore rule: hidden from counts (C29).
    assert_eq!(recent[0]["itemCount"], 21);
    assert!(recent[0]["openedAt"].as_str().unwrap().ends_with('Z'));
    assert_eq!(recent[0]["available"], true);
    let sub = root.join("Image").join("Saga");
    let opened = h.ok("library_open", json!({ "root": sub.to_string_lossy() }));
    assert_eq!(opened["kind"], "opened");
    assert_eq!(opened["info"]["root"], json!(root_s));
    assert!(opened["info"]["warnings"].is_array());
    h.wait_scan();

    // A second Library on the same folder (another window) is refused politely.
    let err = archivist_core::Library::open(&root).unwrap_err();
    assert_eq!(
        open_error(err),
        "This folder is already open in another Archivist window."
    );
}

#[test]
fn cancel_scan_emits_cancelled() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Big");
    fs::create_dir_all(&root).unwrap();
    for i in 0..40 {
        fs::write(
            root.join(format!("f{i:04}.pdf")),
            vec![(i % 251) as u8; 2000],
        )
        .unwrap();
    }
    let h = Harness::new(&tmp.path().join("config"));
    let held = hold();
    let root_s = h.pick(&root);
    h.ok(
        "library_create",
        json!({ "root": root_s, "name": "Big", "kind": "custom" }),
    );
    // The held scan reports where it is.
    assert_eq!(h.ok("scan_status", json!({}))["phase"], "walking");
    h.ok("scan_cancel", json!({}));
    drop(held);
    let events = h.wait_scan();
    assert_eq!(events.last().unwrap()["phase"], "cancelled", "{events:?}");
    assert!(h.quiet());
    assert_eq!(h.ok("scan_status", json!({}))["phase"], "cancelled");
    // Not stuck: a new scan runs to the end.
    h.ok("scan_start", json!({}));
    assert_eq!(h.wait_scan().last().unwrap()["phase"], "done");
}

/// Cancel answers at once even while another command holds the state mutex (it used
/// to queue behind it, so Cancel seemed to do nothing for a while).
#[test]
fn cancel_does_not_wait_for_the_state_mutex() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Lib");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("a.pdf"), b"%PDF-1.4 a").unwrap();
    let h = Harness::new(&tmp.path().join("config"));
    let held = hold();
    let root_s = h.pick(&root);
    h.ok(
        "library_create",
        json!({ "root": root_s, "name": "Lib", "kind": "custom" }),
    );
    let handle = h.app.handle().clone();
    let busy = std::thread::spawn(move || hold_state(&handle, Duration::from_secs(3)));
    std::thread::sleep(Duration::from_millis(200));
    let started = std::time::Instant::now();
    h.ok("scan_cancel", json!({}));
    let took = started.elapsed();
    assert!(took < Duration::from_millis(1_000), "{took:?}");
    // The scan stops on its own; its end is reported once the state is free again.
    let events = h.wait_scan();
    assert_eq!(events.last().unwrap()["phase"], "cancelled", "{events:?}");
    drop(held);
    busy.join().unwrap();
    // A stale session is refused, as before.
    let err = h
        .call("scan_cancel", json!({ "session": 999_999 }))
        .unwrap_err();
    assert!(err.as_str().unwrap().contains("Another library"), "{err}");
}

/// A small, realistic comics folder: organized publishers, a flat Downloads folder and
/// a publisher spelled two ways.
fn comics_fixture(root: &std::path::Path) {
    let mut n = 0u8;
    let mut file = |rel: &str| {
        n = n.wrapping_add(1);
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let bytes: Vec<u8> = (0..(1000 + n as usize * 7))
            .map(|i| (i as u8) ^ n)
            .collect();
        fs::write(path, bytes).unwrap();
    };
    for i in 1..=6 {
        file(&format!("Image/Saga/Saga v0{i} ({}).cbz", 2011 + i));
    }
    for i in 1..=4 {
        file(&format!("Marvel/Daredevil/Daredevil v0{i} (2019).cbz"));
    }
    for i in 1..=3 {
        file(&format!("DC Comics/Batman/Batman v0{i}.cbz"));
    }
    for i in 1..=3 {
        file(&format!("Sprocket Press/Moonward/Moonward v0{i}.cbz"));
    }
    file("Sprocket Press Comics/Tidewater/Tidewater v01.cbz");
    file("Downloads/Saga v07 (2017).cbz");
    file("Downloads/Daredevil v05 (2019).cbz");
    file("Downloads/scan_0042.cbz");
}

#[test]
fn scan_analyze_review() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Comics");
    fs::create_dir_all(&root).unwrap();
    comics_fixture(&root);
    let h = Harness::new(&tmp.path().join("config"));
    let root_s = h.pick(&root);
    h.ok(
        "library_create",
        json!({ "root": root_s, "name": "Comics", "kind": "comics", "organize": true }),
    );
    let events = h.wait_scan();
    let done = events.last().unwrap();
    assert_eq!(done["phase"], "done", "{events:?}");
    assert_eq!(done["newItems"], 20);
    // 19 or 20: the core's C3 fix leaves the unplaceable scan in Unsorted.
    let review = done["needsReview"].as_u64().unwrap();
    assert!((19..=20).contains(&review), "{done}");
    let steps: Vec<&str> = events.iter().filter_map(|e| e["step"].as_str()).collect();
    for step in ["extracting", "grouping", "resolving", "writing"] {
        assert!(steps.contains(&step), "{steps:?}");
    }

    // Proposals: suggested breadcrumbs with new nodes, plain-language clues.
    let proposals = h.ok("proposals_list", json!({}));
    let items = proposals["items"].as_array().unwrap();
    assert_eq!(items.len(), 20);
    // Values a correction may teach (C6), for the picker's "Always file … under …".
    assert!(items.iter().all(|p| p["teach"].is_array()));
    assert!(items
        .iter()
        .flat_map(|p| p["teach"].as_array().unwrap())
        .all(|t| t["level"].is_string() && t["value"].is_string()));
    let by_title = |t: &str| {
        items
            .iter()
            .find(|p| p["item"]["title"] == t)
            .unwrap_or_else(|| panic!("no proposal for {t}"))
            .clone()
    };
    let saga7 = by_title("Saga v07");
    let names = |p: &Value| -> Vec<String> {
        p["suggestion"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["name"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(names(&saga7), ["Image", "Saga"]); // flat file, placed by its series
    assert_eq!(saga7["suggestion"][0]["isNew"], true);
    assert_eq!(saga7["fileName"], "Saga v07 (2017).cbz");
    assert_eq!(saga7["item"]["path"][1]["name"], "Saga");
    let batman = by_title("Batman v01");
    assert_eq!(names(&batman), ["DC", "Batman"]);
    let texts: Vec<&str> = batman["signals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["text"].as_str().unwrap())
        .collect();
    assert!(
        texts.contains(&"Found “DC Comics” in the folder name"),
        "{texts:?}"
    );
    assert!(texts.contains(&"Looks like volume 1"), "{texts:?}");
    let sure = items
        .iter()
        .filter(|p| p["confidence"].as_f64().unwrap() >= 0.8)
        .count();
    assert!(sure >= 10, "{sure}");
    let scan42 = items
        .iter()
        .find(|p| p["item"]["title"] == "scan #42")
        .cloned();
    if let Some(scan42) = &scan42 {
        assert_eq!(scan42["suggestion"], json!([]));
    }

    // Look-alike publishers get a merge hint.
    let nodes = proposals["nodes"].as_array().unwrap();
    let comics = nodes
        .iter()
        .find(|n| n["node"]["name"] == "Sprocket Press Comics")
        .unwrap();
    assert_eq!(comics["similar"][0]["name"], "Sprocket Press");
    assert_eq!(comics["examples"], json!(["Tidewater v01"]));
    assert_eq!(nodes[0]["node"]["name"], "Sprocket Press Comics"); // hints first

    // Ontology tree: flat, typed, with counts; only names that are used.
    let tree = h.ok("ontology_tree", json!({}));
    assert_eq!(
        tree["types"],
        json!([
            { "id": "publisher", "label": "Publisher", "hierarchical": true },
            { "id": "series", "label": "Series", "hierarchical": true }
        ])
    );
    let node = |tree: &Value, name: &str| {
        tree["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["name"] == name)
            .cloned()
    };
    let image = node(&tree, "Image").unwrap();
    assert_eq!(
        (image["count"].as_u64(), image["pending"].as_u64()),
        (Some(0), Some(7))
    );
    assert_eq!(image["status"], "proposed");
    assert!(
        node(&tree, "Dark Horse").is_none(),
        "unused seeds stay hidden"
    );
    let saga = node(&tree, "Saga").unwrap();
    assert_eq!(saga["path"], json!([image["id"], saga["id"]]));

    // Accept one: it gets a place and its path is confirmed.
    assert_eq!(
        h.ok(
            "proposal_accept",
            json!({ "ids": [saga7["id"]], "place": null })
        ),
        1
    );
    h.wait_suggested();
    let tree = h.ok("ontology_tree", json!({}));
    let image = node(&tree, "Image").unwrap();
    assert_eq!(image["status"], "confirmed");
    assert_eq!(
        (image["count"].as_u64(), image["pending"].as_u64()),
        (Some(1), Some(6))
    );
    let stats = h.ok("library_stats", json!({}));
    assert_eq!(
        (stats["accepted"].as_u64(), stats["review"].as_u64()),
        (Some(1), Some(review - 1))
    );
    let uid = saga7["item"]["uid"].clone();
    let item = h.ok("item_get", json!({ "uid": uid }));
    assert_eq!(item["status"], "accepted");
    assert_eq!(item["path"][0]["name"], "Image");
    assert!(item["signals"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["text"] == "File name mentions volume 7"));
    // Accepting it again is harmless.
    assert_eq!(
        h.ok(
            "proposal_accept",
            json!({ "ids": [saga7["id"]], "place": null })
        ),
        0
    );

    // "Change": put a suggestion under Saga (a user correction).
    let tide = by_title("Tidewater v01");
    let corrected = scan42.clone().unwrap_or_else(|| by_title("Moonward v01"));
    assert_eq!(
        h.ok(
            "proposal_accept",
            json!({ "ids": [corrected["id"]], "place": saga["path"], "teach": [] })
        ),
        1
    );
    h.wait_suggested();
    let item = h.ok("item_get", json!({ "uid": corrected["item"]["uid"] }));
    assert_eq!(item["path"][1]["name"], "Saga");

    // Leave one unsorted.
    let unsorted = h.ok("library_stats", json!({}))["unsorted"]
        .as_u64()
        .unwrap();
    assert_eq!(h.ok("proposal_reject", json!({ "ids": [tide["id"]] })), 1);
    assert_eq!(h.ok("library_stats", json!({}))["unsorted"], unsorted + 1);

    // Bulk-accept everything Archivist is sure about.
    let n = h
        .ok("proposal_accept_all", json!({ "minConfidence": 0.8 }))
        .as_u64()
        .unwrap();
    // Saga v07 and the corrected item were sure ones and are already placed.
    assert!(n as usize + 2 >= sure, "{n} of {sure}");
    h.wait_suggested();
    // Accepted places are known now, so items like them may have become sure in turn
    // (suggestions are refreshed after every placement); accept those too.
    for _ in 0..4 {
        let more = h.ok("proposal_accept_all", json!({ "minConfidence": 0.8 }));
        if more == 0 {
            break;
        }
        h.wait_suggested();
    }
    let left = h.ok("proposals_list", json!({}));
    assert!(left["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["confidence"].as_f64().unwrap() < 0.8));

    // Ontology edits: merge the look-alike, rename, create, move, reject.
    let tree = h.ok("ontology_tree", json!({}));
    let sprocket = node(&tree, "Sprocket Press").unwrap();
    h.ok(
        "node_create",
        json!({ "type": "publisher", "name": "Sprocket Press Comics" }),
    ); // existing name: returns it, no error
    let moonward = node(&tree, "Moonward").unwrap();
    let err = h
        .call("node_rename", json!({ "id": moonward["id"], "name": "  " }))
        .unwrap_err();
    assert_eq!(err, "Please type a name.");
    h.ok(
        "node_rename",
        json!({ "id": sprocket["id"], "name": "Sprocket Press Inc" }),
    );
    let tree = h.ok("ontology_tree", json!({}));
    let renamed = node(&tree, "Sprocket Press Inc").unwrap();
    assert_eq!(renamed["status"], "confirmed");
    let created = h.ok(
        "node_create",
        json!({ "type": "series", "name": "Night Train" }),
    );
    assert_eq!(created["status"], "confirmed");
    assert_eq!(created["path"], json!([created["id"]]));
    let err = h
        .call(
            "node_merge",
            json!({ "id": created["id"], "intoId": renamed["id"] }),
        )
        .unwrap_err();
    assert!(err.as_str().unwrap().starts_with("Cannot merge"), "{err}");
    h.ok("node_reject", json!({ "id": created["id"] }));
    // Merging moves the series and confirms the target; the old name stays an alias.
    let tree = h.ok("ontology_tree", json!({}));
    let marvel = node(&tree, "Marvel").unwrap();
    h.ok(
        "node_merge",
        json!({ "id": renamed["id"], "intoId": marvel["id"] }),
    );
    let tree = h.ok("ontology_tree", json!({}));
    assert!(node(&tree, "Sprocket Press Inc").is_none());
    let moonward = node(&tree, "Moonward").unwrap();
    assert_eq!(moonward["path"][0], marvel["id"]);
    let marvel = node(&tree, "Marvel").unwrap();
    assert_eq!(
        marvel["count"].as_u64().unwrap() + marvel["pending"].as_u64().unwrap(),
        // Daredevil and Moonward. Moonward was never bulk-accepted: its place was made
        // of names analysis proposed itself (review C2), so Sprocket Press stayed
        // unconfirmed and Tidewater, left unsorted, gets no suggestion under it.
        5 + 3
    );
    assert_eq!(
        h.call("node_confirm", json!({ "id": 99_999 })).unwrap_err(),
        "That tag no longer exists. Try refreshing."
    );

    // A new place by path, for an item analysis could not place (F3).
    let left = h.ok("proposals_list", json!({}));
    if let Some(p) = left["items"].as_array().unwrap().first() {
        let uid = p["item"]["uid"].clone();
        h.ok(
            "item_assign_path",
            json!({ "uid": uid, "names": ["Night Owl Press", "Lanterns"] }),
        );
        h.wait_suggested();
        let item = h.ok("item_get", json!({ "uid": uid }));
        assert_eq!(item["status"], "accepted");
        assert_eq!(item["path"][0]["name"], "Night Owl Press", "{item}");
        assert_eq!(item["path"][1]["name"], "Lanterns", "{item}");
    }
    assert_eq!(
        h.call("item_assign_path", json!({ "uid": "nope", "names": [" "] }))
            .unwrap_err(),
        "Please type a name."
    );

    // While a scan runs, review changes and Organize are refused with a plain message.
    {
        let _held = hold();
        h.ok("scan_start", json!({}));
        let busy = h
            .call("proposal_accept_all", json!({ "minConfidence": 0.0 }))
            .unwrap_err();
        assert!(busy.as_str().unwrap().contains("still sorting"), "{busy}");
        let busy = h.call("plan_build", json!({})).unwrap_err();
        assert!(
            busy.as_str().unwrap().contains("organize as soon"),
            "{busy}"
        );
        let busy = h.call(
            "settings_save",
            json!({ "settings": h.ok("settings_get", json!({})) }),
        );
        assert!(busy.is_err());
    }
    let events = h.wait_scan();
    assert_eq!(events.last().unwrap()["phase"], "done");
    // Re-analysis leaves accepted items alone.
    assert!(
        h.ok("library_stats", json!({}))["accepted"]
            .as_u64()
            .unwrap()
            >= 12
    );
}

fn status_of(h: &Harness, uid: &Value) -> String {
    h.ok("item_get", json!({ "uid": uid }))["status"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn organize_preview_apply_undo_and_history() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Comics");
    fs::create_dir_all(&root).unwrap();
    comics_fixture(&root);
    // An extra copy of a file: one file belongs to one item, so it stays put (D4).
    fs::create_dir_all(root.join("Zed")).unwrap();
    fs::copy(
        root.join("Image/Saga/Saga v02 (2013).cbz"),
        root.join("Zed/Saga v02 (2013).cbz"),
    )
    .unwrap();
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");
    let accepted = h
        .ok("proposal_accept_all", json!({ "minConfidence": 0.0 }))
        .as_u64()
        .unwrap();
    assert!(accepted >= 10, "{accepted}");
    let stats = h.ok("library_stats", json!({}));
    assert_eq!(stats["accepted"], accepted);
    assert_eq!(stats["toOrganize"], 0);

    // Preview: moves grouped by destination folder, the extra copy named.
    let plan = h.ok("plan_build", json!({}));
    assert_eq!(plan["mode"], "move");
    let groups = plan["groups"].as_array().unwrap();
    assert!(!groups.is_empty(), "{plan}");
    let folders: Vec<&str> = groups
        .iter()
        .map(|g| g["folder"].as_str().unwrap())
        .collect();
    let mut sorted = folders.clone();
    sorted.sort();
    assert_eq!(folders, sorted);
    let moves: Vec<&Value> = groups
        .iter()
        .flat_map(|g| g["moves"].as_array().unwrap())
        .collect();
    assert_eq!(plan["moveCount"].as_u64().unwrap() as usize, moves.len());
    assert!(moves
        .iter()
        .all(|m| m["title"].is_string() && m["size"].as_u64().unwrap() > 0));
    assert!(
        plan["duplicates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["path"] == "Zed/Saga v02 (2013).cbz"
                || d["path"] == "Image/Saga/Saga v02 (2013).cbz"),
        "{plan}"
    );
    assert!(plan["ready"].as_u64().unwrap() >= accepted.min(moves.len() as u64));

    // Apply without one item.
    let skip = moves[0].clone();
    let result = h.ok(
        "plan_apply",
        json!({ "planId": plan["id"], "exclude": [skip["itemUid"]] }),
    );
    let events = h.wait_plan();
    assert_eq!(events.last().unwrap()["phase"], "done", "{events:?}");
    assert!(events.iter().all(|e| e["planId"] == plan["id"]));
    assert_eq!(result["cancelled"], false);
    assert_eq!(result["failed"], json!([]));
    let entry = &result["entry"];
    assert_eq!(entry["status"], "applied", "{result}");
    let skipped_moves = moves
        .iter()
        .filter(|m| m["itemUid"] == skip["itemUid"])
        .count();
    assert_eq!(
        result["moved"].as_u64().unwrap() as usize,
        moves.len() - skipped_moves
    );
    assert!(entry["summary"].as_str().unwrap().starts_with("Moved "));
    assert_eq!(status_of(&h, &skip["itemUid"]), "accepted");
    assert!(root.join(skip["from"].as_str().unwrap()).is_file());
    let moved = moves
        .iter()
        .find(|m| m["itemUid"] != skip["itemUid"])
        .unwrap();
    assert!(root.join(moved["to"].as_str().unwrap()).is_file());
    assert!(!root.join(moved["from"].as_str().unwrap()).exists());
    assert_eq!(status_of(&h, &moved["itemUid"]), "filed");
    // The preview was used up.
    assert_eq!(
        h.call("plan_apply", json!({ "planId": plan["id"], "exclude": [] }))
            .unwrap_err(),
        json!("This preview is out of date. Please review it again.")
    );
    let history = h.ok("history_list", json!({}));
    assert_eq!(history.as_array().unwrap().len(), 1);
    assert_eq!(history[0]["id"], entry["id"]);
    assert!(history[0]["appliedAt"].as_str().unwrap().ends_with('Z'));
    // Moved files open from their new place.
    h.ok("reveal_path", json!({ "path": moved["to"] }));

    // Undo puts everything back.
    let undone = h.ok("plan_undo", json!({ "historyId": entry["id"] }));
    assert_eq!(h.wait_plan().last().unwrap()["phase"], "done");
    assert_eq!(undone["entry"]["status"], "undone", "{undone}");
    assert!(undone["restored"].as_u64().unwrap() > 0);
    assert!(root.join(moved["from"].as_str().unwrap()).is_file());
    assert_eq!(status_of(&h, &moved["itemUid"]), "accepted");
    assert_eq!(h.ok("history_list", json!({}))[0]["status"], "undone");
    assert!(h
        .call("plan_undo", json!({ "historyId": entry["id"] }))
        .is_err());
    assert_eq!(h.wait_plan().last().unwrap()["phase"], "error");
    h.ok("plan_cancel", json!({})); // nothing running: harmless

    // An interrupted organize (the app was closed mid-way) is offered on open.
    h.ok("library_close", json!({}));
    let mut lib = archivist_core::Library::open(&root).unwrap();
    let plan = lib.plan(&archivist_core::PlanScope::All).unwrap();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let stop = |_p: archivist_core::FilingProgress| {
        cancel.store(true, std::sync::atomic::Ordering::Relaxed)
    };
    let report = lib.apply(&plan, &stop, &cancel).unwrap();
    assert!(report.cancelled);
    let first = plan.moves[0].clone();
    drop(lib);
    // As if another computer had started it (a synced library).
    let journal = root
        .join(".archivist/journal")
        .join(format!("{}.json", report.journal_id));
    let mut record: Value = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
    record["machine_id"] = json!("another-computer");
    record["host"] = json!("STUDIO-PC");
    fs::write(&journal, serde_json::to_vec(&record).unwrap()).unwrap();

    h.ok("library_open", json!({ "root": root.to_string_lossy() }));
    assert!(h.quiet(), "the scan waits until the user decided");
    let pending = h.ok("journal_pending", json!({}));
    assert_eq!(pending.as_array().unwrap().len(), 1, "{pending}");
    assert_eq!(pending[0]["status"], "interrupted");
    assert_eq!(pending[0]["interrupted"], "organize");
    let err = h.call("plan_build", json!({})).unwrap_err();
    assert!(err.as_str().unwrap().contains("interrupted"), "{err}");
    // Scans and assignments wait too, with the message the UI turns into the prompt.
    let interrupted = json!(
        "An earlier organize was interrupted. Finish it or put everything back first (you'll find it in History)."
    );
    assert_eq!(h.call("scan_start", json!({})).unwrap_err(), interrupted);
    let uid = h.ok("items_query", json!({ "query": {} }))["items"][0]["uid"].clone();
    assert_eq!(
        h.call(
            "item_assign_path",
            json!({ "uid": uid, "names": ["Somewhere", "Else"] })
        )
        .unwrap_err(),
        interrupted
    );
    // Started elsewhere: the user is asked first, and says yes by adopting it.
    assert_eq!(
        h.call("journal_rollback", json!({ "id": pending[0]["id"] }))
            .unwrap_err(),
        json!("This organize was started on STUDIO-PC. Finish it here?")
    );
    assert_eq!(h.wait_plan().last().unwrap()["phase"], "error");
    assert_eq!(h.ok("journal_strays", json!({})), json!([]));
    h.ok("journal_adopt", json!({ "id": pending[0]["id"] }));
    let back = h.ok("journal_rollback", json!({ "id": pending[0]["id"] }));
    assert_eq!(h.wait_plan().last().unwrap()["phase"], "done");
    assert_eq!(back["entry"]["status"], "undone", "{back}");
    assert!(root.join(&first.from).is_file());
    assert_eq!(h.ok("journal_pending", json!({})), json!([]));
    // Now the held-back scan runs.
    assert_eq!(h.wait_scan().last().unwrap()["phase"], "done");
}

#[test]
fn failed_open_keeps_the_open_library() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("A");
    fs::create_dir_all(&root).unwrap();
    fixture(&root);
    let not_lib = tmp.path().join("Not a library");
    fs::create_dir_all(&not_lib).unwrap();
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");

    let other = h.pick(&not_lib);
    let err = h
        .call("library_open", json!({ "root": other }))
        .unwrap_err();
    assert!(
        err.as_str().unwrap().contains("isn't an Archivist library"),
        "{err}"
    );
    let inside = h.pick(&root.join("Image"));
    assert!(h
        .call(
            "library_create",
            json!({ "root": inside, "name": "X", "kind": "comics" })
        )
        .is_err());
    let unpicked = tmp.path().join("elsewhere");
    assert!(h
        .call(
            "library_open",
            json!({ "root": unpicked.to_string_lossy() })
        )
        .is_err());
    // A is still open and answers.
    assert_eq!(h.ok("items_query", json!({ "query": {} }))["total"], 24);
    assert_eq!(h.ok("library_stats", json!({}))["all"], 24);
}

#[test]
fn reveal_uses_exact_lookup_and_disk_spelling() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Comics");
    let dir = root.join("Marvel/X-Men");
    fs::create_dir_all(&dir).unwrap();
    // More than 50 search candidates rank ahead of the target.
    for i in 1..=110u32 {
        let bytes: Vec<u8> = (0..1000u32)
            .map(|b| (b ^ i) as u8)
            .chain(i.to_le_bytes())
            .collect();
        fs::write(dir.join(format!("Uncanny X-Men {i}.cbz")), bytes).unwrap();
    }
    fs::write(dir.join("X-Men 1.cbz"), b"the one").unwrap();
    // A decomposed (NFD) name, as macOS writes them.
    fs::write(root.join("Marvel/Cafe\u{301} Stories.cbz"), b"cafe").unwrap();
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");

    h.ok("reveal_path", json!({ "path": "Marvel/X-Men/X-Men 1.cbz" }));
    h.ok(
        "open_path",
        json!({ "path": "Marvel/Caf\u{e9} Stories.cbz" }),
    );
    let opened = h.opened();
    assert_eq!(opened.len(), 2);
    assert!(opened[0].1.ends_with("X-Men 1.cbz"));
    assert!(opened[1].1.is_file(), "{opened:?}");
    if cfg!(windows) {
        // NTFS does not normalize: only the on-disk (NFD) spelling exists.
        assert_eq!(
            opened[1].1.file_name().unwrap().to_string_lossy(),
            "Cafe\u{301} Stories.cbz"
        );
    }
}

#[test]
fn switch_and_close_during_a_scan() {
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("A");
    let b = tmp.path().join("B");
    for root in [&a, &b] {
        fs::create_dir_all(root).unwrap();
        fixture(root);
    }
    drop(archivist_core::Library::create(&b, "B", "comics").unwrap());
    let h = Harness::new(&tmp.path().join("config"));
    let a_s = h.pick(&a);
    let b_s = h.pick(&b);

    let held = hold();
    h.ok(
        "library_create",
        json!({ "root": a_s, "name": "A", "kind": "comics" }),
    );
    assert_eq!(
        h.events.recv_timeout(Duration::from_secs(5)).unwrap()["phase"],
        "walking"
    );
    // Switch while A scans: B opens, A's scan stops quietly and A's lock is free.
    let info = h.ok("library_open", json!({ "root": b_s }))["info"].clone();
    assert_eq!(info["name"], "B");
    drop(archivist_core::Library::open(&a).expect("A was released"));
    let _ = h.events.recv_timeout(Duration::from_secs(5)); // B's "walking"
    drop(held);
    let events = h.wait_scan();
    assert_eq!(events.last().unwrap()["phase"], "done");
    assert!(h.quiet(), "nothing from A's scan");
    assert_eq!(h.ok("library_stats", json!({}))["all"], 24);

    // Close while a scan runs: returns promptly, no stray events, lock released.
    let held = hold();
    h.ok("scan_start", json!({}));
    let _ = h.events.recv_timeout(Duration::from_secs(5));
    h.ok("library_close", json!({}));
    drop(held);
    assert!(h.quiet());
    drop(archivist_core::Library::open(&b).expect("B was released"));
    assert_eq!(h.ok("scan_status", json!({})), json!(null));
}

#[test]
fn suspicious_vanish_is_reported_and_can_be_confirmed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Comics");
    fs::create_dir_all(&root).unwrap();
    fixture(&root);
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");

    // Everything disappears at once, as when a drive is not connected.
    let away = tmp.path().join("away");
    fs::create_dir_all(&away).unwrap();
    for d in ["Image", "Marvel", "Downloads", "Docs"] {
        fs::rename(root.join(d), away.join(d)).unwrap();
    }
    h.ok("scan_start", json!({}));
    let done = h.wait_scan().last().cloned().unwrap();
    assert_eq!(done["phase"], "done", "{done}");
    assert_eq!(done["suspiciousVanish"], true, "{done}");
    assert!(done["vanished"].as_u64().unwrap() >= 20, "{done}");
    assert_eq!(h.ok("library_stats", json!({}))["missing"], 0);

    // The user says they really are gone.
    h.ok("scan_confirm_missing", json!({}));
    let done = h.wait_scan().last().cloned().unwrap();
    assert_eq!(done["phase"], "done", "{done}");
    assert!(done.get("suspiciousVanish").is_none(), "{done}");
    assert!(
        h.ok("library_stats", json!({}))["missing"]
            .as_u64()
            .unwrap()
            >= 20
    );
}

#[test]
fn recent_list_keeps_unreachable_libraries() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Drive").join("Comics");
    fs::create_dir_all(&root).unwrap();
    fixture(&root);
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");
    h.ok("library_close", json!({}));
    // The drive is unplugged.
    fs::remove_dir_all(tmp.path().join("Drive")).unwrap();
    let recent = h.ok("library_recent", json!({}));
    assert_eq!(recent.as_array().unwrap().len(), 1);
    assert_eq!(recent[0]["available"], false);
    let err = h
        .call("library_open", json!({ "root": recent[0]["root"] }))
        .unwrap_err();
    assert!(err.as_str().unwrap().contains("can't be found"), "{err}");
    h.ok(
        "library_recent_remove",
        json!({ "root": recent[0]["root"] }),
    );
    assert_eq!(h.ok("library_recent", json!({})), json!([]));
}

#[test]
fn open_elsewhere_and_damaged_catalog_can_be_resolved() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Comics");
    fs::create_dir_all(&root).unwrap();
    fixture(&root);
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");
    h.ok("library_close", json!({}));
    let root_s = root.to_string_lossy().into_owned();
    let meta = root.join(".archivist");

    // Another computer has it open (fresh stamp): refused, naming it; "Open anyway" works.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let stamp = json!({ "machine_id": "someone-else", "host": "STUDIO-PC", "opened": now - 60, "heartbeat": now - 30 });
    fs::write(meta.join("open-on.json"), stamp.to_string()).unwrap();
    let out = h.ok("library_open", json!({ "root": root_s }));
    assert_eq!(out["kind"], "open-elsewhere", "{out}");
    assert_eq!(out["host"], "STUDIO-PC");
    assert!(out["since"].as_str().unwrap().ends_with('Z'));
    assert!(
        h.call("items_query", json!({ "query": {} })).is_err(),
        "not opened"
    );
    let out = h.ok("library_open", json!({ "root": root_s, "force": true }));
    assert_eq!(out["kind"], "opened", "{out}");
    let kinds: Vec<&str> = out["info"]["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["kind"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"took-over"), "{kinds:?}");
    h.wait_scan();
    let backups = h.ok("backups_list", json!({}));
    h.ok("library_close", json!({}));

    // The catalog is damaged: the latest snapshot is offered and restores it.
    let catalog = meta.join("catalog.sqlite3");
    for ext in ["", "-wal", "-shm"] {
        let _ = fs::remove_file(format!("{}{ext}", catalog.display()));
    }
    fs::write(&catalog, b"this is not a database at all, sorry").unwrap();
    let out = h.ok("library_open", json!({ "root": root_s }));
    assert_eq!(out["kind"], "catalog-damaged", "{out}");
    assert_eq!(out["wrongLibrary"], false);
    // A snapshot is taken when the library is opened.
    assert!(!backups.as_array().unwrap().is_empty(), "{backups}");
    let id = out["backup"]["id"].clone();
    assert!(out["backup"]["createdAt"].as_str().unwrap().ends_with('Z'));
    assert_eq!(out["missing"], false);
    // Restoring while another computer seems to have it open: the same choice as opening.
    fs::write(meta.join("open-on.json"), stamp.to_string()).unwrap();
    let out = h.ok(
        "library_restore_backup",
        json!({ "root": root_s, "id": id }),
    );
    assert_eq!(out["kind"], "open-elsewhere", "{out}");
    assert_eq!(out["host"], "STUDIO-PC");
    let out = h.ok(
        "library_restore_backup",
        json!({ "root": root_s, "id": id, "force": true }),
    );
    assert_eq!(out["kind"], "opened", "{out}");
    assert_eq!(h.ok("library_stats", json!({}))["all"], 24);
    h.wait_scan();

    // Another computer takes it over while it is open here: the app is told, calmly, and
    // the library is closed here.
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    h.app.listen_any(TAKEN_OVER_EVENT, move |e| {
        let _ = tx
            .lock()
            .unwrap()
            .send(serde_json::from_str::<Value>(e.payload()).unwrap());
    });
    let session = out["info"]["session"].clone();
    fs::write(meta.join("open-on.json"), stamp.to_string()).unwrap();
    heartbeat_now(&h.app);
    let told = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(told, json!({ "session": session, "host": "STUDIO-PC" }));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while h.call("library_stats", json!({})).is_ok() {
        assert!(std::time::Instant::now() < deadline, "closed here");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        h.call("library_stats", json!({})).unwrap_err(),
        json!("No library is open")
    );
    let _ = fs::remove_file(meta.join("open-on.json"));

    // The records are missing altogether: say so, and offer new, empty ones. (Closing
    // finishes on its own thread: wait until the files are let go.)
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while catalog.exists() {
        for ext in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{ext}", catalog.display()));
        }
        assert!(std::time::Instant::now() < deadline, "catalog let go");
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = h.ok("library_open", json!({ "root": root_s }));
    assert_eq!(out["kind"], "catalog-damaged", "{out}");
    assert_eq!(out["missing"], true);
    let out = h.ok("library_new_catalog", json!({ "root": root_s }));
    assert_eq!(out["kind"], "opened", "{out}");
    h.wait_scan();
    assert_eq!(h.ok("library_stats", json!({}))["all"], 24, "found again");
}

// ---- Thumbnails (M6) ---------------------------------------------------------------

fn png(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 4) as u8, (y * 2) as u8, 90]));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn cbz(entries: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn covers_are_generated_in_the_background_and_listed_as_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Covers");
    fs::create_dir_all(root.join("Image/Saga")).unwrap();
    let cover = png(120, 180);
    fs::write(
        root.join("Image/Saga/Saga v01.cbz"),
        cbz(&[("page2.png", &png(10, 10)), ("cover.png", &cover)]),
    )
    .unwrap();
    // Not a readable archive: no cover, the UI draws one.
    fs::write(root.join("Image/Saga/Saga v02.cbz"), b"not a zip at all").unwrap();
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");

    // After the scan, covers are rendered off the library lock and announced in batches.
    let mut ready = Vec::new();
    loop {
        let p = h
            .thumb_progress
            .recv_timeout(Duration::from_secs(30))
            .expect("thumbs progress");
        while let Ok(batch) = h.thumb_events.try_recv() {
            ready.extend(batch["items"].as_array().unwrap().clone());
        }
        if p["finished"] == true {
            break;
        }
    }
    while let Ok(batch) = h.thumb_events.try_recv() {
        ready.extend(batch["items"].as_array().unwrap().clone());
    }
    assert_eq!(ready.len(), 1, "{ready:?}");
    let small = ready[0]["thumb"].as_str().unwrap().to_owned();
    let large = ready[0]["thumbLarge"].as_str().unwrap().to_owned();
    assert!(std::path::Path::new(&small).is_absolute(), "{small}");
    assert!(std::path::Path::new(&small).is_file(), "{small}");
    assert!(small.ends_with("-256.jpg") && large.ends_with("-512.jpg"));
    let rel = std::path::Path::new(&small)
        .strip_prefix(std::path::absolute(&root).unwrap())
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    assert!(rel.starts_with(".archivist/thumbs/"), "{rel}");

    // S14: covers come on their own scheme, only from this library's thumbs folder and
    // always as images; a document planted there, or any other file, is not served.
    let thumb_url = |path: &str| {
        let encoded: String = path
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect();
        format!("http://archivist-thumb.localhost/{encoded}")
    };
    let (status, mime, body) = thumb_get(&h.app, &thumb_url(&small));
    assert_eq!((status, mime.as_str()), (200, "image/jpeg"));
    assert_eq!(body, fs::read(&small).unwrap());
    let thumbs_dir = std::path::Path::new(&small).parent().unwrap().to_owned();
    fs::write(thumbs_dir.join("evil.html"), "<script>x()</script>").unwrap();
    fs::write(thumbs_dir.join("evil.jpg.html"), "<script>x()</script>").unwrap();
    let outside = std::path::absolute(root.join("Image/Saga/Saga v01.cbz")).unwrap();
    let elsewhere = tmp.path().join("elsewhere.jpg");
    fs::write(&elsewhere, b"jpeg?").unwrap();
    for path in [
        thumbs_dir.join("evil.html"),
        thumbs_dir.join("evil.jpg.html"),
        outside,
        std::path::absolute(&elsewhere).unwrap(),
        thumbs_dir.join("..").join("..").join("library.toml"),
    ] {
        let url = thumb_url(&path.to_string_lossy());
        assert_eq!(thumb_get(&h.app, &url).0, 404, "{url}");
    }
    assert!(navigation_allowed("http://tauri.localhost/index.html"));
    assert!(navigation_allowed("tauri://localhost/"));
    assert!(navigation_allowed("blob:http://tauri.localhost/1234"));
    for url in [
        "file:///C:/Users/me/Downloads/book.html",
        "https://example.com/",
        "http://archivist-thumb.localhost/x.jpg",
        "javascript:alert(1)",
    ] {
        assert!(!navigation_allowed(url), "{url}");
    }

    // Item rows (and the inspector) carry the cached paths.
    let page = h.ok("items_query", json!({ "query": {} }));
    let items = page["items"].as_array().unwrap();
    let v1 = items.iter().find(|i| i["title"] == "Saga v01").unwrap();
    let v2 = items.iter().find(|i| i["title"] == "Saga v02").unwrap();
    assert_eq!(v1["uid"], ready[0]["uid"]);
    assert_eq!(v1["thumb"], json!(small));
    assert_eq!(v1["thumbLarge"], json!(large));
    assert_eq!(v2["thumb"], json!(null));
    assert_eq!(v2["thumbLarge"], json!(null));
    let item = h.ok("item_get", json!({ "uid": v1["uid"] }));
    assert_eq!(item["thumbLarge"], json!(large));
    assert!(item.get("id").is_none(), "the catalog id is not sent");

    // A rescan finds everything cached: nothing new to announce.
    h.ok("scan_start", json!({}));
    h.wait_scan();
    let p = h
        .thumb_progress
        .recv_timeout(Duration::from_secs(30))
        .unwrap();
    assert_eq!(p["finished"], true);
    assert_eq!(p["total"], 0);
    assert!(h.thumb_events.try_recv().is_err());
}

#[test]
fn updater_is_off_without_a_public_key() {
    let tmp = tempfile::tempdir().unwrap();
    let h = Harness::new(&tmp.path().join("config"));
    assert_eq!(h.ok("updater_enabled", json!({})), json!(false));
}

/// A command look-up that prints `response` (no fake binary needed: `type` / `cat`).
fn command_lookup(root: &std::path::Path, response: &std::path::Path, extra: &str) {
    let command = if cfg!(windows) {
        format!("['cmd', '/C', 'type', '{}']", response.display())
    } else {
        format!("['cat', '{}']", response.display())
    };
    let path = root.join(".archivist").join("library.toml");
    let text = fs::read_to_string(&path).unwrap();
    let base = text.split("\n[providers]").next().unwrap().to_owned();
    fs::write(
        &path,
        format!(
            "{base}\n[providers]\nenabled = [\"fake\"]\n\n[providers.fake]\nkind = \"command\"\ncommand = {command}\n{extra}\n"
        ),
    )
    .unwrap();
}

fn lookup<'a>(list: &'a Value, id: &str) -> &'a Value {
    list["lookups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == id)
        .unwrap_or_else(|| panic!("no look-up {id}: {list}"))
}

#[test]
fn lookups_need_consent_and_run_in_the_background() {
    use archivist_core::providers::{Approvals, MemorySecrets};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Comics");
    fs::create_dir_all(&root).unwrap();
    fixture(&root);
    let h = Harness::new(&tmp.path().join("config"));
    // Never this user's approval file or keychain.
    provider_env(
        &h.app,
        archivist_core::ProviderEnv::new(
            Approvals::at(tmp.path().join("approvals.json")),
            Arc::new(MemorySecrets::new()),
        ),
    );
    h.create(&root, "comics");
    let list = h.ok("providers_list", json!({}));
    // New comics libraries list Metron and ComicVine; neither is allowed yet.
    let ids: Vec<&Value> = list["lookups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| &l["id"])
        .collect();
    assert_eq!(ids, [&json!("metron"), &json!("comicvine")], "{list}");
    assert!(list["lookups"]
        .as_array()
        .unwrap()
        .iter()
        .all(|l| l["status"] == "not-allowed"));
    assert_eq!(
        h.call("providers_run", json!({ "scope": { "kind": "inbox" } }))
            .unwrap_err(),
        json!(
            "No look-up is allowed on this computer yet. You can allow one in Settings › Look-ups."
        )
    );

    let response = tmp.path().join("response.json");
    fs::write(
        &response,
        r#"{"tags":[{"type":"publisher","value":"Looked Up","confidence":0.9},
                    {"type":"series","value":"Found Series","confidence":0.9}]}"#,
    )
    .unwrap();
    command_lookup(&root, &response, "");
    let list = h.ok("providers_list", json!({}));
    let fake = lookup(&list, "fake");
    assert_eq!(fake["status"], "not-allowed", "{fake}");
    assert_eq!(fake["kind"], "command");
    assert_eq!(fake["name"], "Your script “fake”");
    assert_eq!(fake["ready"], false);
    assert!(
        fake["summary"].as_str().unwrap().starts_with("Runs "),
        "{fake}"
    );
    assert!(fake["runs"].is_string());
    let shown = fake["configHash"].as_str().unwrap().to_owned();
    // Enabled is only an intent: it doesn't run.
    assert!(h
        .call("providers_run", json!({ "scope": { "kind": "inbox" } }))
        .is_err());

    // The definition changes after it was shown: allowing what was shown is refused.
    command_lookup(&root, &response, "timeout = 30");
    let refused = h
        .call(
            "provider_allow",
            json!({ "id": "fake", "configHash": shown }),
        )
        .unwrap_err();
    assert!(
        refused
            .as_str()
            .unwrap()
            .contains("changed since you looked"),
        "{refused}"
    );
    let list = h.ok("providers_list", json!({}));
    assert_eq!(lookup(&list, "fake")["status"], "not-allowed");
    let hash = lookup(&list, "fake")["configHash"].clone();
    // Review P4: the page alone cannot allow it. The call raises a native dialog
    // (built in Rust); while nobody says yes there, nothing is allowed.
    assert!(confirm_prompts(&h.app).is_empty());
    let list = h.ok(
        "provider_allow",
        json!({ "id": "fake", "configHash": hash }),
    );
    assert_eq!(lookup(&list, "fake")["status"], "not-allowed", "{list}");
    let prompts = confirm_prompts(&h.app);
    assert_eq!(prompts.len(), 1);
    assert!(
        prompts[0].starts_with("Allow Your script “fake” on this computer?"),
        "{}",
        prompts[0]
    );
    assert!(prompts[0].contains("runs a program"), "{}", prompts[0]);
    assert!(prompts[0].contains("cmd") || prompts[0].contains("cat"));
    assert!(h
        .call("providers_run", json!({ "scope": { "kind": "inbox" } }))
        .is_err());
    // The person says yes in the dialog.
    confirm_lookups(&h.app, true);
    let list = h.ok(
        "provider_allow",
        json!({ "id": "fake", "configHash": hash }),
    );
    assert_eq!(lookup(&list, "fake")["status"], "allowed");
    assert_eq!(lookup(&list, "fake")["ready"], true);

    // Asking runs in the background, with progress events and a result.
    assert_eq!(
        h.call(
            "providers_run",
            json!({ "scope": { "kind": "items", "uids": [] } })
        )
        .unwrap_err(),
        json!("Please choose at least one item first.")
    );
    h.ok("providers_run", json!({ "scope": { "kind": "inbox" } }));
    let events = h.wait_providers();
    let done = events.last().unwrap();
    assert_eq!(done["phase"], "done", "{events:?}");
    assert_eq!(done["automatic"], false);
    let result = &done["result"];
    assert!(result["asked"].as_u64().unwrap() > 0, "{result}");
    assert!(result["touched"].as_u64().unwrap() > 0, "{result}");
    let answered = result["answered"].as_u64().unwrap();
    assert!(
        answered > 0 && answered <= result["items"].as_u64().unwrap(),
        "{result}"
    );
    assert_eq!(result["failed"], 0);
    assert_eq!(result["askedLookups"], json!(["Your script “fake”"]));
    assert!(events
        .iter()
        .any(|e| e["phase"] == "asking" && e["lookup"] == "Your script “fake”"));
    assert_eq!(h.ok("providers_status", json!({})), json!(null));
    // The answers show up as plain clues on the suggestions.
    let proposals = h.ok("proposals_list", json!({})).to_string();
    assert!(
        proposals.contains("Your script “fake” suggested “Looked Up › Found Series”"),
        "{proposals}"
    );

    // After a scan, when the library asks for it (answers come from the cache now).
    let list = h.ok("providers_set_auto", json!({ "auto": true }));
    assert_eq!(list["auto"], true);
    h.ok("scan_start", json!({}));
    assert_eq!(h.wait_scan().last().unwrap()["phase"], "done");
    let auto = h.wait_providers();
    let done = auto.last().unwrap();
    assert_eq!(done["phase"], "done", "{auto:?}");
    assert_eq!(done["automatic"], true);
    assert!(done["result"]["reused"].as_u64().unwrap() > 0, "{done}");
    // Cached answers still count as answered, though nothing changed.
    assert_eq!(done["result"]["answered"], answered, "{done}");
    assert_eq!(done["result"]["touched"], 0, "{done}");
    h.ok("providers_set_auto", json!({ "auto": false }));
    // Review P8: a synced library.toml that flips `auto` back on is not this
    // computer's consent: it stays off here.
    let toml = root.join(".archivist/library.toml");
    let text = fs::read_to_string(&toml).unwrap();
    let flipped = text.replace("auto = false", "auto = true");
    assert_ne!(text, flipped, "{text}");
    fs::write(&toml, flipped).unwrap();
    assert_eq!(h.ok("providers_list", json!({}))["auto"], false);

    // While a scan holds the library, look-ups are still listed live and can be
    // allowed or stopped (that needs no library lock).
    {
        let _held = hold();
        h.ok("scan_start", json!({}));
        let list = h.ok("provider_revoke", json!({ "id": "fake" }));
        assert_eq!(list["busy"], false, "{list}");
        assert_eq!(lookup(&list, "fake")["status"], "not-allowed");
        let hash = lookup(&list, "fake")["configHash"].clone();
        let list = h.ok(
            "provider_allow",
            json!({ "id": "fake", "configHash": hash }),
        );
        assert_eq!(lookup(&list, "fake")["status"], "allowed");
    }
    assert_eq!(h.wait_scan().last().unwrap()["phase"], "done");

    // Stop allowing: it doesn't run any more.
    let list = h.ok("provider_revoke", json!({ "id": "fake" }));
    assert_eq!(lookup(&list, "fake")["status"], "not-allowed");
    assert!(h
        .call("providers_run", json!({ "scope": { "kind": "all" } }))
        .is_err());

    // The two common cases are added through the app (still to be allowed).
    let added = h.ok(
        "provider_add",
        json!({ "draft": { "kind": "openlibrary" } }),
    );
    assert_eq!(added["id"], "openlibrary");
    let ol = lookup(&added["list"], "openlibrary");
    assert_eq!(ol["status"], "not-allowed");
    assert_eq!(ol["name"], "Open Library");
    assert_eq!(
        ol["summary"],
        "Looks up books by their ISBN, or their title and author, at https://openlibrary.org."
    );
    let added = h.ok(
        "provider_add",
        json!({ "draft": { "kind": "llm", "address": "http://localhost:11434/v1", "model": "qwen2.5:14b", "textChars": 4000 } }),
    );
    let id = added["id"].as_str().unwrap().to_owned();
    let ai = lookup(&added["list"], &id);
    assert_eq!(ai["name"], "Your AI model");
    assert_eq!(ai["local"], true);
    assert_eq!(
        ai["summary"],
        "Sends file names, folders, details read from the files and the first 4,000 characters of text to http://localhost:11434/v1 (on this computer)."
    );
    assert_eq!(ai["hasCredential"], false);
    let text = fs::read_to_string(root.join(".archivist/library.toml")).unwrap();
    assert!(
        text.contains("[providers.fake]") && text.contains("timeout = 30"),
        "{text}"
    );

    // Models are listed for a service by name, never for an address from the page.
    for service in ["https://elsewhere.example/v1", "nobody"] {
        let args = json!({ "service": service, "key": "sk-secret" });
        assert!(h.call("provider_models", args).is_err());
    }

    // Keys: only for the address the user was shown; never sent back.
    let wrong = h.call(
        "provider_set_key",
        json!({ "id": id, "keyFor": "https://elsewhere.example", "key": "sk-secret" }),
    );
    assert!(wrong.is_err());
    let list = h.ok(
        "provider_set_key",
        json!({ "id": id, "keyFor": "http://localhost:11434/v1", "key": "sk-secret" }),
    );
    assert_eq!(lookup(&list, &id)["hasCredential"], true);
    assert!(!list.to_string().contains("sk-secret"));
    let list = h.ok(
        "provider_clear_key",
        json!({ "id": id, "keyFor": "http://localhost:11434/v1" }),
    );
    assert_eq!(lookup(&list, &id)["hasCredential"], false);

    let list = h.ok("provider_remove", json!({ "id": id }));
    assert!(list["lookups"]
        .as_array()
        .unwrap()
        .iter()
        .all(|l| l["id"] != id.as_str()));
}

#[test]
fn comic_lookups_need_a_login_or_key_and_are_skipped_without() {
    use archivist_core::providers::{Approvals, MemorySecrets};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Comics");
    fs::create_dir_all(&root).unwrap();
    fixture(&root);
    let h = Harness::new(&tmp.path().join("config"));
    // Never this user's approval file or keychain.
    provider_env(
        &h.app,
        archivist_core::ProviderEnv::new(
            Approvals::at(tmp.path().join("approvals.json")),
            Arc::new(MemorySecrets::new()),
        ),
    );
    h.create(&root, "comics");
    confirm_lookups(&h.app, true);

    // Both are listed with what they need from the keychain.
    let list = h.ok("providers_list", json!({}));
    let metron = lookup(&list, "metron");
    assert_eq!(metron["name"], "Metron", "{metron}");
    assert_eq!(metron["title"], "Comic details from Metron");
    assert_eq!(metron["kind"], "metron");
    assert_eq!(metron["credential"], "login");
    assert_eq!(metron["credentialRequired"], true);
    assert_eq!(metron["hasCredential"], false);
    assert_eq!(metron["account"], json!(null));
    assert_eq!(metron["origin"], "https://metron.cloud");
    assert_eq!(metron["ready"], false);
    let summary = metron["summary"].as_str().unwrap();
    assert!(summary.starts_with("Sends the series name"), "{summary}");
    assert!(
        metron["sends"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s.as_str().unwrap().starts_with(char::is_uppercase)),
        "{metron}"
    );
    let cv = lookup(&list, "comicvine");
    assert_eq!(cv["name"], "ComicVine");
    assert_eq!(cv["title"], "Comic details from ComicVine");
    assert_eq!(cv["credential"], "api-key");
    assert_eq!(cv["credentialRequired"], true);
    assert_eq!(cv["origin"], "https://comicvine.gamespot.com");

    // A login: checked, trimmed, saved for the origin shown; never sent back.
    let login = |user: &str, password: &str, origin: &str| {
        h.call(
            "provider_set_login",
            json!({ "id": "metron", "keyFor": origin, "user": user, "password": password }),
        )
    };
    let m = "https://metron.cloud";
    assert_eq!(
        login(" ", "pw", m).unwrap_err(),
        json!("Please enter your user name.")
    );
    assert_eq!(
        login("a:b", "pw", m).unwrap_err(),
        json!("A user name can't contain “:”. Please check it.")
    );
    assert_eq!(
        login("martin", "", m).unwrap_err(),
        json!("Please enter your password.")
    );
    assert!(login("martin", "pw", "https://elsewhere.example")
        .unwrap_err()
        .as_str()
        .unwrap()
        .contains("address of this look-up changed"));
    let list = login(" martin ", "s3cret pw", m).unwrap();
    let metron = lookup(&list, "metron");
    assert_eq!(metron["hasCredential"], true, "{metron}");
    assert_eq!(metron["account"], "martin");
    assert!(!list.to_string().contains("s3cret"), "{list}");
    // ComicVine takes a key, not a login.
    assert!(h
        .call(
            "provider_set_login",
            json!({ "id": "comicvine", "keyFor": "https://comicvine.gamespot.com", "user": "a", "password": "b" }),
        )
        .is_err());

    // Or a Metron API token instead (a secret without ':').
    assert!(h
        .call(
            "provider_set_key",
            json!({ "id": "metron", "keyFor": m, "key": "user:pw" }),
        )
        .is_err());
    let list = h.ok(
        "provider_set_key",
        json!({ "id": "metron", "keyFor": m, "key": " tok-123 " }),
    );
    assert_eq!(lookup(&list, "metron")["hasCredential"], true);
    assert_eq!(lookup(&list, "metron")["account"], json!(null));
    let list = h.ok("provider_clear_key", json!({ "id": "metron", "keyFor": m }));
    assert_eq!(lookup(&list, "metron")["hasCredential"], false);

    // The sign-up pages open in the system browser, by name only.
    h.ok("open_service_page", json!({ "page": "metron-signup" }));
    h.ok("open_service_page", json!({ "page": "comicvine-api" }));
    assert!(h
        .call(
            "open_service_page",
            json!({ "page": "https://evil.example" })
        )
        .is_err());
    let urls: Vec<String> = h
        .opened()
        .iter()
        .map(|(_, p)| p.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        urls,
        [
            "https://metron.cloud/accounts/signup/",
            "https://comicvine.gamespot.com/api/"
        ]
    );

    // Allowed without its key: not ready, and asking says what's missing.
    let hash = lookup(&list, "comicvine")["configHash"].clone();
    let list = h.ok(
        "provider_allow",
        json!({ "id": "comicvine", "configHash": hash }),
    );
    assert_eq!(lookup(&list, "comicvine")["status"], "allowed");
    assert_eq!(lookup(&list, "comicvine")["ready"], false);
    let refused = h
        .call("providers_run", json!({ "scope": { "kind": "inbox" } }))
        .unwrap_err();
    assert!(
        refused.as_str().unwrap().contains("login or API key"),
        "{refused}"
    );

    // With another look-up ready, a run skips ComicVine and says so.
    let response = tmp.path().join("response.json");
    fs::write(&response, r#"{"tags":[]}"#).unwrap();
    command_lookup(
        &root,
        &response,
        "\n[providers.comicvine]\nkind = \"comicvine\"",
    );
    let list = h.ok("providers_list", json!({}));
    assert_eq!(lookup(&list, "comicvine")["status"], "allowed", "{list}");
    let hash = lookup(&list, "fake")["configHash"].clone();
    h.ok(
        "provider_allow",
        json!({ "id": "fake", "configHash": hash }),
    );
    let hash = lookup(&list, "comicvine")["configHash"].clone();
    h.ok(
        "provider_allow",
        json!({ "id": "comicvine", "configHash": hash }),
    );
    h.ok("providers_run", json!({ "scope": { "kind": "inbox" } }));
    let events = h.wait_providers();
    let done = events.last().unwrap();
    assert_eq!(done["phase"], "done", "{events:?}");
    assert_eq!(
        done["result"]["missingCredential"],
        json!([{ "id": "comicvine", "lookup": "ComicVine", "credential": "api-key" }]),
        "{done}"
    );
    assert_eq!(
        done["result"]["askedLookups"],
        json!(["Your script “fake”"])
    );

    // Added through the app in any library.
    let added = h.ok("provider_add", json!({ "draft": { "kind": "metron" } }));
    assert_eq!(added["id"], "metron");
    assert_eq!(lookup(&added["list"], "metron")["status"], "not-allowed");
}

#[test]
fn placing_an_item_gives_its_siblings_a_suggestion() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("lib");
    for (rel, body) in [
        ("Black Cloak/Black Cloak - Vol 01.pdf", "one"),
        ("Black Cloak/Black Cloak - Vol 02.pdf", "two"),
        ("Saga v01.cbz", "saga one"),
        ("Saga v02.cbz", "saga two"),
    ] {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");
    let proposal = |title: &str| {
        h.ok("proposals_list", json!({}))["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["item"]["title"] == title)
            .cloned()
            .unwrap_or_else(|| panic!("no proposal for {title}"))
    };
    let names = |p: &Value| -> Vec<String> {
        p["suggestion"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["name"].as_str().unwrap().to_owned())
            .collect()
    };
    assert!(names(&proposal("Black Cloak v02")).is_empty());

    // A new place typed in the picker: the other volume follows.
    let v01 = proposal("Black Cloak v01");
    h.ok(
        "item_assign_path",
        json!({ "uid": v01["item"]["uid"], "names": ["Image", "Black Cloak"] }),
    );
    h.wait_suggested();
    let v02 = proposal("Black Cloak v02");
    assert_eq!(names(&v02), ["Image", "Black Cloak"]);
    assert!(v02["confidence"].as_f64().unwrap() >= 0.5, "{v02}");
    assert_eq!(v02["item"]["status"], "proposed");

    // An existing place chosen for a card (proposal_accept with a node) does the same.
    let image = h.ok(
        "node_create",
        json!({ "type": "publisher", "name": "Image" }),
    );
    let saga = h.ok("node_create", json!({ "type": "series", "name": "Saga" }));
    let saga1 = proposal("Saga v01");
    assert_eq!(
        h.ok(
            "proposal_accept",
            json!({ "ids": [saga1["id"]], "place": [image["id"], saga["id"]] })
        ),
        1
    );
    h.wait_suggested();
    assert_eq!(names(&proposal("Saga v02")), ["Image", "Saga"]);

    // "Undo" in the toast: the card comes back with a suggestion.
    h.ok("items_unplace", json!({ "uids": [saga1["item"]["uid"]] }));
    assert_eq!(names(&proposal("Saga v01")), ["Image", "Saga"]);
    assert!(h
        .call("items_unplace", json!({ "uids": [saga1["item"]["uid"]] }))
        .is_err());
}

/// Placements in a row share one pass, and a preview asked for before it has its result.
#[test]
fn suggestions_follow_placements_in_the_background() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("lib");
    fs::create_dir_all(&root).unwrap();
    for name in ["Black Cloak", "Night Train", "Lanterns"] {
        for v in 1..=2 {
            let file = format!("{name} v0{v}.cbz");
            fs::write(root.join(&file), &file).unwrap();
        }
    }
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");
    let suggested = |title: &str| {
        h.ok("proposals_list", json!({}))["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["item"]["title"] == title)
            .map(|p| p["suggestion"].as_array().unwrap().len())
            .unwrap()
    };
    let place = |name: &str| {
        let items = h.ok("proposals_list", json!({}))["items"].clone();
        let first = format!("{name} v01");
        let item = items
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["item"]["title"] == first.as_str());
        h.ok(
            "item_assign_path",
            json!({ "uid": item.unwrap()["item"]["uid"], "names": ["Image", name] }),
        );
    };
    place("Black Cloak");
    place("Night Train");
    h.wait_suggested();
    assert_eq!(suggested("Black Cloak v02"), 2);
    assert_eq!(suggested("Night Train v02"), 2);

    place("Lanterns");
    h.ok("plan_build", json!({}));
    assert_eq!(suggested("Lanterns v02"), 2);
    // One pass for the first two, none after the preview made up the last.
    assert!(h
        .suggested_events
        .recv_timeout(Duration::from_secs(3))
        .is_err());
}

#[test]
fn incomplete_suggestions_say_what_is_missing_and_are_not_accepted_in_bulk() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("lib");
    let mut files: Vec<String> = (1..=3)
        .map(|i| format!("Image/Saga/Saga v0{i} ({}).cbz", 2011 + i))
        .collect();
    files.extend((1..=2).map(|i| format!("The Invisibles v1 00{i} [Morrison & Yeowell].cbr")));
    for rel in &files {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, rel.as_bytes()).unwrap();
    }
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");
    let items = h.ok("proposals_list", json!({}))["items"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(items.len(), 5);
    let sure: Vec<&Value> = items.iter().filter(|p| p["confident"] == true).collect();
    let incomplete: Vec<&Value> = items.iter().filter(|p| !p["missing"].is_null()).collect();
    assert_eq!(sure.len(), 3, "{items:#?}");
    assert!(sure.iter().all(|p| p["missing"].is_null()));
    assert_eq!(incomplete.len(), 2, "{items:#?}");
    for p in &incomplete {
        assert_eq!(p["missing"], "publisher");
        assert_eq!(p["confident"], false);
        assert!(p["suggestion"].as_array().unwrap().is_empty());
    }
    // "Accept all", at any threshold, takes only the complete ones.
    assert_eq!(
        h.ok("proposal_accept_all", json!({ "minConfidence": 0.0 })),
        3
    );
    let left = h.ok("proposals_list", json!({}))["items"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(left.len(), 2);
    assert!(left.iter().all(|p| p["missing"] == "publisher"));
}

#[test]
fn online_only_files_are_reported_and_listed_as_greyed_items() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Comics");
    fs::create_dir_all(&root).unwrap();
    fixture(&root);
    // Online-only files that were never read (iCloud stubs stand for `Name.cbz`).
    fs::write(root.join("Image/Saga/.Saga v10.cbz.icloud"), b"stub").unwrap();
    fs::write(root.join("Downloads/.Paper Girls v01.cbz.icloud"), b"stub").unwrap();
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");

    // The first scan's `done` carries them (create waits for it); rescan to see it.
    h.ok("scan_start", json!({}));
    let done = h.wait_scan().last().cloned().unwrap();
    assert_eq!(done["phase"], "done", "{done}");
    assert_eq!(done["onlineOnly"], 2, "{done}");
    assert_eq!(
        done["onlineOnlyPaths"],
        json!(["Downloads/Paper Girls v01.cbz", "Image/Saga/Saga v10.cbz"])
    );
    // They are items, so "All items" counts them.
    assert_eq!(h.ok("library_stats", json!({}))["all"], 26);

    let page = h.ok(
        "items_query",
        json!({ "query": { "list": "all", "search": "Saga v10" } }),
    );
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{page}");
    assert_eq!(items[0]["onlineOnly"], true);
    assert_eq!(items[0]["title"], "Saga v10");
    assert_eq!(items[0]["thumb"], json!(null));
    let uid = items[0]["uid"].clone();
    let item = h.ok("item_get", json!({ "uid": uid }));
    assert_eq!(item["onlineOnly"], true);
    assert_eq!(item["fileCount"], 1);
    assert_eq!(item["files"][0]["state"], "pending");
    assert_eq!(item["files"][0]["hash"], "");
    assert_eq!(item["files"][0]["path"], "Image/Saga/Saga v10.cbz");
    // A normal item is not online-only.
    let saga = h.ok(
        "items_query",
        json!({ "query": { "list": "all", "search": "Saga v02" } }),
    );
    assert_eq!(saga["items"][0]["onlineOnly"], false, "{saga}");
}

#[test]
fn tags_are_shown_browsed_edited_and_used_as_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Tagged");
    let info = |genre: &str, series: &str| {
        format!(
            "<ComicInfo><Series>{series}</Series><Number>1</Number><Year>1994</Year>\
             <Genre>{genre}</Genre><Writer>Grant Morrison</Writer><Imprint>Vertigo</Imprint>\
             </ComicInfo>"
        )
    };
    for (rel, genre, series) in [
        (
            "DC/The Invisibles/The Invisibles 001.cbz",
            "Horror, Sci-Fi",
            "The Invisibles",
        ),
        (
            "DC/Doom Patrol/Doom Patrol 001.cbz",
            "Superhero",
            "Doom Patrol",
        ),
    ] {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let xml = info(genre, series);
        fs::write(
            &path,
            cbz(&[
                ("page1.jpg", rel.as_bytes()),
                ("ComicInfo.xml", xml.as_bytes()),
            ]),
        )
        .unwrap();
    }
    let h = Harness::new(&tmp.path().join("config"));
    let created = h.create(&root, "comics");
    assert_eq!(created["tagLevels"], json!([]));
    let list = h.ok(
        "items_query",
        json!({ "query": { "search": "Invisibles" } }),
    );
    let uid = list["items"][0]["uid"].clone();

    // The item's tags with where they came from, and its details.
    let item = h.ok("item_get", json!({ "uid": uid }));
    let tags = item["tags"].as_array().unwrap();
    let tag = |name: &str| {
        tags.iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in {tags:?}"))
            .clone()
    };
    assert_eq!(tag("Horror")["facet"], "genre");
    assert_eq!(tag("Horror")["source"], "comicinfo");
    assert_eq!(tag("Science Fiction")["facet"], "genre");
    assert_eq!(tag("Grant Morrison")["facet"], "writer");
    assert_eq!(tag("Vertigo")["facet"], "imprint");
    assert_eq!(item["details"]["year"], "1994");

    // Tag groups, then "Browse by" counts and filtering by them.
    let facets = h.ok("facets_list", json!({}));
    let genre = facets
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == "genre")
        .unwrap();
    assert_eq!(
        (genre["values"].as_u64(), genre["items"].as_u64()),
        (Some(3), Some(2))
    );
    assert_eq!(genre["label"], "Genre");
    assert_eq!(genre["folderLevel"], false);
    let decade = facets.as_array().unwrap().last().unwrap();
    assert_eq!(
        (decade["id"].as_str(), decade["derived"].as_bool()),
        (Some("decade"), Some(true))
    );
    let counts = h.ok(
        "facet_counts",
        json!({ "query": { "list": "all" }, "facet": null, "limit": null }),
    );
    let group = |id: &str| -> Value {
        counts
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("no {id} in {counts}"))
    };
    assert_eq!(group("writer")["values"][0]["count"], 2);
    assert_eq!(group("decade")["values"][0]["key"], "d:1990");
    assert_eq!(group("decade")["values"][0]["name"], "1990s");
    let horror_key = group("genre")["values"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "Horror")
        .unwrap()["key"]
        .clone();
    assert!(horror_key.as_str().unwrap().starts_with("t:"));
    let filtered = h.ok(
        "items_query",
        json!({ "query": { "list": "all", "tags": [horror_key, "d:1990"] } }),
    );
    assert_eq!(filtered["total"], 1);
    let none = h.ok(
        "items_query",
        json!({ "query": { "list": "all", "tags": ["d:1950"] } }),
    );
    assert_eq!(none["total"], 0);
    let one_group = h.ok(
        "facet_counts",
        json!({ "query": { "list": "all", "tags": [horror_key] }, "facet": "genre", "limit": 1 }),
    );
    assert_eq!(one_group.as_array().unwrap().len(), 1);
    assert_eq!(one_group[0]["total"], 3);

    // Type-ahead, adding and removing; search follows.
    let values = h.ok(
        "tag_values",
        json!({ "facet": "genre", "search": "sci", "limit": null }),
    );
    assert_eq!(values[0]["name"], "Science Fiction");
    let noir = h.ok(
        "item_tag_add",
        json!({ "uid": uid, "facet": "genre", "name": "noir" }),
    );
    assert_eq!(
        (noir["name"].as_str(), noir["source"].as_str()),
        (Some("Noir"), Some("user"))
    );
    let found = h.ok("items_query", json!({ "query": { "search": "noir" } }));
    assert_eq!(found["total"], 1);
    let horror_id = tag("Horror")["id"].clone();
    h.ok("item_tag_remove", json!({ "uid": uid, "id": horror_id }));
    let item = h.ok("item_get", json!({ "uid": uid }));
    assert!(!item["tags"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "Horror"));
    let err = h
        .call(
            "item_tag_add",
            json!({ "uid": uid, "facet": "nope", "name": "x" }),
        )
        .unwrap_err();
    assert!(err.as_str().unwrap().contains("not a tag group"), "{err}");
    let err = h
        .call(
            "item_tag_add",
            json!({ "uid": uid, "facet": "genre", "name": "  " }),
        )
        .unwrap_err();
    assert_eq!(err, "Type a name for the tag.");

    // Remove everything one source said.
    let sources = h.ok("tag_source_counts", json!({}));
    assert_eq!(sources["user"], 1);
    let removed = h.ok("tags_remove_source", json!({ "source": "comicinfo" }));
    assert!(removed.as_u64().unwrap() >= 6, "{removed}");
    let sources = h.ok("tag_source_counts", json!({}));
    assert!(sources.get("comicinfo").is_none(), "{sources}");

    // Settings › Tags.
    let mood = h.ok("facet_add", json!({ "label": "Mood" }));
    assert_eq!(
        (mood["id"].as_str(), mood["values"].as_u64()),
        (Some("mood"), Some(0))
    );
    h.ok("facet_rename", json!({ "id": "mood", "label": "Feel" }));
    assert_eq!(h.ok("facet_remove", json!({ "id": "mood" })), 0);
    let err = h
        .call("facet_add", json!({ "label": "Genre" }))
        .unwrap_err();
    assert!(err.as_str().unwrap().contains("already"), "{err}");

    // A tag group as a folder level.
    let mut settings = h.ok("settings_get", json!({}));
    assert_eq!(settings["tagLevels"], json!([]));
    settings["levels"] = json!(["universe", "publisher", "series"]);
    settings["tagLevels"] = json!(["universe"]);
    settings["template"] = json!("{universe?}/{publisher}/{series}/{file}");
    let saved = h.ok("settings_save", json!({ "settings": settings }));
    assert_eq!(saved["tagLevels"], json!(["universe"]));
    let facets = h.ok("facets_list", json!({}));
    assert!(facets
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["id"] == "universe" && f["folderLevel"] == true));
    let err = h
        .call("facet_remove", json!({ "id": "universe" }))
        .unwrap_err();
    assert!(err.as_str().unwrap().contains("folder level"), "{err}");
    settings["tagLevels"] = json!(["series"]);
    assert!(h
        .call("settings_save", json!({ "settings": settings }))
        .is_err());
    settings["levels"] = json!(["universe"]);
    settings["tagLevels"] = json!(["universe"]);
    let err = h
        .call("settings_save", json!({ "settings": settings }))
        .unwrap_err();
    assert!(
        err.as_str().unwrap().contains("at least one folder level"),
        "{err}"
    );
}

// ---- Reader (design §9.1) ------------------------------------------------------------

/// A page URL as the webview builds it (`convertFileSrc` encodes the `/`).
fn page_url(token: &Value, page: &str) -> String {
    format!(
        "http://archivist-page.localhost/{}%2F{page}",
        token.as_str().unwrap()
    )
}

fn uid_of(h: &Harness, title: &str) -> Value {
    let page = h.ok("items_query", json!({ "query": { "search": title } }));
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["title"] == title)
        .unwrap_or_else(|| panic!("no {title} in {page}"))["uid"]
        .clone()
}

fn reader_library(tmp: &std::path::Path) -> (std::path::PathBuf, Vec<u8>, Vec<u8>, Vec<u8>) {
    let root = tmp.join("Reading");
    fs::create_dir_all(root.join("Image/Saga")).unwrap();
    fs::create_dir_all(root.join("Image/Paper Girls")).unwrap();
    fs::create_dir_all(root.join("Books")).unwrap();
    let (a0, a1, b0) = (png(10, 15), png(12, 18), png(30, 20));
    fs::write(
        root.join("Image/Saga/Saga v01.cbz"),
        cbz(&[
            ("p10.png", &png(14, 21)),
            ("p2.png", &a1),
            ("p1.png", &a0),
            ("__MACOSX/._p1.png", b"junk"),
        ]),
    )
    .unwrap();
    fs::write(
        root.join("Image/Paper Girls/Paper Girls v01.cbz"),
        cbz(&[("01.png", &b0), ("02.png", &png(5, 5))]),
    )
    .unwrap();
    let epub = cbz(&[
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", b"<container/>"),
    ]);
    fs::write(root.join("Books/Tiny Book.epub"), &epub).unwrap();
    fs::write(root.join("Books/Manual.pdf"), b"%PDF-1.4\n%%EOF\n").unwrap();
    fs::write(root.join("Books/notes.txt"), b"not readable here").unwrap();
    fs::write(root.join("Image/Saga/.Saga v02.cbz.icloud"), b"stub").unwrap();
    (root, a0, a1, b0)
}

#[test]
fn the_reader_serves_pages_only_for_the_open_book() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, a0, a1, b0) = reader_library(tmp.path());
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");

    let saga = uid_of(&h, "Saga v01");
    let girls = uid_of(&h, "Paper Girls v01");
    let a = h.ok("reader_open", json!({ "uid": saga }));
    assert_eq!(a["kind"], "comic");
    assert_eq!(a["pages"], 3);
    assert_eq!(a["title"], "Saga v01");
    assert_eq!(a["reading"], "reading", "opening an unmarked item");
    assert_eq!(a["position"], json!(null));
    assert_eq!(a["rtl"], false);
    assert_eq!(a["path"], "Image/Saga/Saga v01.cbz");
    let token_a = a["token"].clone();
    assert_eq!(token_a.as_str().unwrap().len(), 32);
    let b = h.ok("reader_open", json!({ "uid": girls }));
    let token_b = b["token"].clone();
    assert_ne!(token_a, token_b);

    // Pages in natural order, junk skipped.
    let (status, mime, body) = reader_get(&h.app, &page_url(&token_a, "0"));
    assert_eq!((status, mime.as_str()), (200, "image/png"));
    assert_eq!(body, a0);
    assert_eq!(reader_get(&h.app, &page_url(&token_a, "1")).2, a1);
    assert_eq!(reader_get(&h.app, &page_url(&token_b, "0")).2, b0);
    // Asked for again: the same page, and the log says that nothing failed here.
    let again = format!("{}?retry=1", page_url(&token_a, "0"));
    assert_eq!(reader_get(&h.app, &again).2, a0);
    let log = archivist_core::home::local_dir()
        .unwrap()
        .join("logs/reader.log");
    let logged = |what: &str| fs::read_to_string(&log).unwrap_or_default().contains(what);
    assert!(logged("served on a retry"));
    // A token reaches only its own book: no page 2 in B, whatever A has.
    assert_eq!(reader_get(&h.app, &page_url(&token_a, "2")).0, 200);
    assert_eq!(reader_get(&h.app, &page_url(&token_b, "2")).0, 404);
    // Made-up tokens and paths reach nothing.
    for url in [
        page_url(&json!("0123456789abcdef0123456789abcdef"), "0"),
        "http://archivist-page.localhost/..%2F..%2FReading%2FBooks%2Fnotes.txt".to_owned(),
        format!(
            "http://archivist-page.localhost/{}",
            token_a.as_str().unwrap()
        ),
        page_url(&token_a, "-1"),
        page_url(&token_a, "book"),
    ] {
        assert_eq!(reader_get(&h.app, &url).0, 404, "{url}");
    }
    // Closing kills the token; the other book stays open.
    h.ok("reader_close", json!({ "token": token_a }));
    let (status, _, why) = reader_get(&h.app, &page_url(&token_a, "0"));
    assert_eq!(status, 404);
    assert!(String::from_utf8(why).unwrap().contains("was closed"));
    assert!(logged("no longer open"));
    assert_eq!(reader_get(&h.app, &page_url(&token_b, "0")).0, 200);
    // Closing the library closes every book.
    h.ok("library_close", json!({}));
    assert_eq!(reader_get(&h.app, &page_url(&token_b, "0")).0, 404);
}

#[test]
fn reading_progress_and_status_are_remembered() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, ..) = reader_library(tmp.path());
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");
    let saga = uid_of(&h, "Saga v01");
    let row = |h: &Harness| {
        let page = h.ok("items_query", json!({ "query": { "search": "Saga v01" } }));
        page["items"][0].clone()
    };
    assert_eq!(row(&h)["reading"], "unmarked");
    assert_eq!(row(&h)["progress"], json!(null));
    assert_eq!(row(&h)["readKind"], "comic");

    let book = h.ok("reader_open", json!({ "uid": saga }));
    let token = book["token"].clone();
    let at = |page: u32, finished: bool| {
        json!({ "token": token, "position": {
            "position": page.to_string(), "page": page, "pages": 3,
            "fraction": f64::from(page + 1) / 3.0, "finished": finished,
        }})
    };
    assert_eq!(h.ok("reader_progress", at(1, false))["reading"], "reading");
    let r = row(&h);
    assert!(
        (r["progress"].as_f64().unwrap() - 2.0 / 3.0).abs() < 1e-6,
        "{r}"
    );
    // The last page marks it read; paging back never takes that away.
    assert_eq!(h.ok("reader_progress", at(2, true))["reading"], "read");
    assert_eq!(h.ok("reader_progress", at(0, false))["reading"], "read");
    assert_eq!(row(&h)["reading"], "read");
    h.ok("reader_set_rtl", json!({ "token": token, "rtl": true }));
    h.ok("reader_close", json!({ "token": token }));
    // A closed book takes no more progress.
    assert!(h.call("reader_progress", at(1, false)).is_err());

    // Reopening: where it was left, still read, right to left for the series.
    let again = h.ok("reader_open", json!({ "uid": saga }));
    assert_eq!(again["position"], "0");
    assert_eq!(again["reading"], "read");
    assert_eq!(again["rtl"], true);
    let girls = h.ok(
        "reader_open",
        json!({ "uid": uid_of(&h, "Paper Girls v01") }),
    );
    assert_eq!(girls["rtl"], false, "another series");

    // The user changes it in Details.
    let set = h.ok(
        "item_set_reading",
        json!({ "uid": saga, "reading": "unmarked" }),
    );
    assert_eq!(set["reading"], "unmarked");
    assert_eq!(row(&h)["reading"], "unmarked");
    assert!(h
        .call(
            "item_set_reading",
            json!({ "uid": saga, "reading": "skimmed" })
        )
        .is_err());
    assert_eq!(
        h.ok("reader_open", json!({ "uid": saga }))["reading"],
        "reading"
    );
}

#[test]
fn progress_waits_while_a_scan_holds_the_library() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, ..) = reader_library(tmp.path());
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");
    let saga = uid_of(&h, "Saga v01");
    let token = h.ok("reader_open", json!({ "uid": saga }))["token"].clone();
    let held = hold();
    h.ok("scan_start", json!({}));
    let out = h.ok(
        "reader_progress",
        json!({ "token": token, "position": {
            "position": "2", "page": 2, "pages": 3, "fraction": 1.0, "finished": true,
        }}),
    );
    assert_eq!(out["reading"], "read", "what it will be");
    drop(held);
    h.wait_scan();
    // Written when the scan lets go of the library (S18): lists read from the catalog.
    let page = h.ok("items_query", json!({ "query": { "search": "Saga v01" } }));
    assert_eq!(page["items"][0]["reading"], "read");
    h.ok("reader_close", json!({ "token": token }));
    let page = h.ok("items_query", json!({ "query": { "search": "Saga v01" } }));
    assert_eq!(page["items"][0]["reading"], "read");
    assert_eq!(page["items"][0]["progress"], 1.0);
}

#[test]
fn books_that_cannot_be_read_here_say_why() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, ..) = reader_library(tmp.path());
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");
    // Online-only.
    let cloud = uid_of(&h, "Saga v02");
    let page = h.ok("items_query", json!({ "query": { "search": "Saga v02" } }));
    assert_eq!(page["items"][0]["readKind"], "comic");
    assert_eq!(
        h.call("reader_open", json!({ "uid": cloud })).unwrap_err(),
        json!("Make it available offline to read it.")
    );
    // No PDF renderer in the tests.
    let pdf = uid_of(&h, "Manual");
    let err = h.call("reader_open", json!({ "uid": pdf })).unwrap_err();
    assert!(err.as_str().unwrap().contains("PDF app"), "{err}");
    // Not a book at all.
    let page = h.ok("items_query", json!({ "query": { "search": "notes" } }));
    if let Some(notes) = page["items"].as_array().unwrap().first() {
        assert_eq!(notes["readKind"], json!(null));
        assert!(h
            .call("reader_open", json!({ "uid": notes["uid"] }))
            .is_err());
    }
}

#[test]
fn an_epub_is_served_file_by_file_to_its_token() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, ..) = reader_library(tmp.path());
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");
    let uid = uid_of(&h, "Tiny Book");
    let book = h.ok("reader_open", json!({ "uid": uid }));
    assert_eq!(book["kind"], "epub");
    assert_eq!(book["pages"], 0);
    // The list of its files, then each file on its own.
    let (status, mime, body) = reader_get(&h.app, &page_url(&book["token"], "entries"));
    assert_eq!((status, mime.as_str()), (200, "application/json"));
    let entries: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        entries,
        json!([
            { "name": "mimetype", "size": 20 },
            { "name": "META-INF/container.xml", "size": 12 },
        ])
    );
    let entry = |name: &str| {
        reader_get(
            &h.app,
            &format!("{}?n={name}", page_url(&book["token"], "entry")),
        )
    };
    let (status, _, body) = entry("META-INF%2Fcontainer.xml");
    assert_eq!((status, body.as_slice()), (200, b"<container/>".as_slice()));
    assert_eq!(entry("mimetype").2, b"application/epub+zip");
    assert_eq!(entry("OEBPS%2Fnone.xhtml").0, 422, "not in the book");
    assert_eq!(
        reader_get(&h.app, &page_url(&book["token"], "entry")).0,
        404
    );
    assert_eq!(reader_get(&h.app, &page_url(&book["token"], "book")).0, 404);
    assert_eq!(reader_get(&h.app, &page_url(&book["token"], "0")).0, 404);
    // EPUB positions are CFIs.
    let out = h.ok(
        "reader_progress",
        json!({ "token": book["token"], "position": {
            "position": "epubcfi(/6/4!/4/2/1:0)", "fraction": 0.25,
        }}),
    );
    assert_eq!(out["reading"], "reading");
    h.ok("reader_close", json!({ "token": book["token"] }));
    let again = h.ok("reader_open", json!({ "uid": uid }));
    assert_eq!(again["position"], "epubcfi(/6/4!/4/2/1:0)");
}

/// S13: while one library replaces another, the screen still shows the first one. A change
/// it sends names that opening and is refused once another library is open; ids that
/// happen to exist in the new library are never touched.
#[test]
fn changes_meant_for_a_library_that_was_replaced_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("A");
    let b = tmp.path().join("B");
    for root in [&a, &b] {
        fs::create_dir_all(root).unwrap();
        comics_fixture(root);
    }
    let h = Harness::new(&tmp.path().join("config"));
    let a_info = h.create(&a, "comics");
    let a_session = a_info["session"].clone();
    let b_info = h.create(&b, "comics");
    let b_session = b_info["session"].clone();
    assert!(a_session.is_u64() && b_session.is_u64());
    assert_ne!(a_session, b_session);

    // B has proposals with ids A's screen could have shown.
    let ids: Vec<Value> = h.ok("proposals_list", json!({}))["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].clone())
        .collect();
    assert!(!ids.is_empty());
    let refused =
        "Another library was opened in the meantime, so nothing was changed. Please try again.";
    for (cmd, args) in [
        (
            "proposal_reject",
            json!({ "ids": ids, "session": a_session }),
        ),
        ("proposal_accept_all", json!({ "session": a_session })),
        (
            "node_create",
            json!({ "type": "publisher", "name": "X", "session": a_session }),
        ),
        ("scan_start", json!({ "session": a_session })),
        ("plan_build", json!({ "session": a_session })),
        ("journal_resume", json!({ "id": "x", "session": a_session })),
        ("backup_restore", json!({ "id": "x", "session": a_session })),
        (
            "item_set_reading",
            json!({ "uid": "x", "reading": "read", "session": a_session }),
        ),
    ] {
        assert_eq!(h.call(cmd, args).unwrap_err(), json!(refused), "{cmd}");
    }
    let still = h.ok("proposals_list", json!({}))["items"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(still, ids.len(), "nothing of B was touched");
    // B's own session (and a caller that names none) is accepted.
    assert_eq!(
        h.ok(
            "proposal_reject",
            json!({ "ids": [ids[0]], "session": b_session })
        ),
        1
    );
    h.ok("scan_start", json!({ "session": b_session }));
    let events = h.wait_scan();
    assert!(
        events.iter().all(|e| e["session"] == b_session),
        "{events:?}"
    );
}

/// S16: restoring a backup closes the library first. Whatever happens next, the answer
/// says where the library is now, never an error that leaves the screen on a closed one.
#[test]
fn a_backup_restore_always_says_where_the_library_is() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Comics");
    fs::create_dir_all(&root).unwrap();
    fixture(&root);
    let h = Harness::new(&tmp.path().join("config"));
    let info = h.create(&root, "comics");
    h.ok("library_close", json!({}));
    let reopened = h.ok("library_open", json!({ "root": h.pick(&root) }));
    h.wait_scan();
    let session = reopened["info"]["session"].clone();
    assert_ne!(session, info["session"], "each opening is its own session");

    // A backup that doesn't exist: the library was closed and is open again, with a new
    // session; the error says why nothing was restored.
    let out = h.ok(
        "backup_restore",
        json!({ "id": "no-such-backup", "session": session }),
    );
    assert_eq!(out["outcome"]["kind"], "opened", "{out}");
    assert_ne!(out["outcome"]["info"]["session"], session);
    assert_eq!(
        out["error"],
        "That backup no longer exists. Try refreshing."
    );
    h.wait_scan();
    assert_eq!(h.ok("library_stats", json!({}))["all"], 24);

    // A real one restores and reopens.
    let backups = h.ok("backups_list", json!({}));
    let id = backups[0]["id"].clone();
    let out = h.ok("backup_restore", json!({ "id": id }));
    assert_eq!(out["outcome"]["kind"], "opened", "{out}");
    assert_eq!(out["error"], json!(null));
}

/// S18: after Organize (or anything) moved an open book, a page that wasn't read yet is
/// still served: the reader finds the file again.
#[test]
fn an_open_book_is_found_again_after_it_moved() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, _, a1, _) = reader_library(tmp.path());
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");
    let saga = uid_of(&h, "Saga v01");
    let book = h.ok("reader_open", json!({ "uid": saga }));
    fs::create_dir_all(root.join("Moved")).unwrap();
    fs::rename(
        root.join("Image/Saga/Saga v01.cbz"),
        root.join("Moved/Saga v01.cbz"),
    )
    .unwrap();
    h.ok("scan_start", json!({}));
    assert_eq!(h.wait_scan().last().unwrap()["phase"], "done");
    let (status, _, body) = reader_get(&h.app, &page_url(&book["token"], "1"));
    assert_eq!(status, 200);
    assert_eq!(body, a1);
}

/// A library for opening content by hash: a two-file item (a comic and its EPUB, joined
/// as alternative formats), a file that will change, one that will vanish and one that
/// will become online-only.
fn content_library(tmp: &std::path::Path) -> std::path::PathBuf {
    let root = tmp.join("Content");
    fs::create_dir_all(root.join("Books")).unwrap();
    fs::write(
        root.join("Books/Saga v01.cbz"),
        cbz(&[("1.png", &png(10, 15)), ("2.png", &png(10, 15))]),
    )
    .unwrap();
    let epub = cbz(&[
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", b"<container/>"),
    ]);
    fs::write(root.join("Books/Saga v01.epub"), epub).unwrap();
    let pages = |n: u32, seed: u32| -> Vec<u8> {
        let images: Vec<(String, Vec<u8>)> = (0..n)
            .map(|i| (format!("{i:02}.png"), png(8 + i, 12 + seed)))
            .collect();
        let entries: Vec<(&str, &[u8])> = images
            .iter()
            .map(|(n, b)| (n.as_str(), b.as_slice()))
            .collect();
        cbz(&entries)
    };
    fs::write(root.join("Books/Changing v01.cbz"), pages(6, 1)).unwrap();
    fs::write(root.join("Books/Lone v01.cbz"), pages(3, 2)).unwrap();
    fs::write(root.join("Books/Cloudy v01.cbz"), pages(4, 3)).unwrap();
    for i in 0..4 {
        fs::write(root.join(format!("Books/Other v0{i}.cbz")), pages(2, 4 + i)).unwrap();
    }
    root
}

/// The content hashes of an item's files, by path.
fn hashes(h: &Harness, title: &str) -> Vec<(String, String)> {
    let item = h.ok("item_get", json!({ "uid": uid_of(h, title) }));
    item["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["path"].as_str().unwrap().to_owned(),
                f["hash"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn hash_of(h: &Harness, title: &str, path: &str) -> String {
    hashes(h, title)
        .into_iter()
        .find(|(p, _)| p == path)
        .unwrap_or_else(|| panic!("no {path} in {title}"))
        .1
}

/// Indexing design §6.4: a search hit opens the file that matched, not the item's
/// preferred file, at its page; a replaced file opens its newest version; online-only and
/// missing content say so; a stale session is refused.
#[test]
fn content_opens_the_exact_file_at_a_position() {
    let tmp = tempfile::tempdir().unwrap();
    let root = content_library(tmp.path());
    let h = Harness::new(&tmp.path().join("config"));
    let info = h.create(&root, "comics");
    let session = info["session"].clone();

    // The two files are one item; `reader_open` opens one of them, the hit the other.
    let files = hashes(&h, "Saga v01");
    assert_eq!(files.len(), 2, "{files:?}");
    let preferred = h.ok("reader_open", json!({ "uid": uid_of(&h, "Saga v01") }));
    let other = files
        .iter()
        .find(|(p, _)| *p != preferred["path"])
        .unwrap()
        .clone();
    let out = h.ok(
        "reader_open_content",
        json!({ "session": session, "hash": other.1, "at": { "spine": 3, "offset": 120 } }),
    );
    assert_eq!(out["state"], "open", "{out}");
    assert_eq!(out["book"]["path"], other.0, "the file that matched");
    assert_eq!(out["book"]["uid"], preferred["uid"]);
    assert_eq!(out["newerVersion"], false);
    if out["book"]["kind"] == "epub" {
        assert_eq!(out["at"], json!({ "spine": 3, "offset": 120 }));
    } else {
        assert_eq!(out["at"], json!({ "page": 0 }));
    }
    // And the other way round: the comic at a page, clamped to its pages.
    let comic = hash_of(&h, "Saga v01", "Books/Saga v01.cbz");
    let out = h.ok(
        "reader_open_content",
        json!({ "hash": comic, "at": { "page": 9 } }),
    );
    assert_eq!(out["book"]["path"], "Books/Saga v01.cbz");
    assert_eq!(out["book"]["kind"], "comic");
    assert_eq!(out["at"], json!({ "page": 1 }));
    // Its pages are served to its token like any book.
    assert_eq!(
        reader_get(&h.app, &page_url(&out["book"]["token"], "1")).0,
        200
    );
    // Comics have no page text; EPUBs are searched in the webview.
    let found = h.ok(
        "reader_find",
        json!({ "token": out["book"]["token"], "page": 1, "terms": ["grapple"] }),
    );
    assert_eq!(found, json!({ "matches": [], "truncated": false }));
    // The reader's own find has nothing to search in a comic either.
    let pages = h.ok(
        "reader_find_pages",
        json!({ "token": out["book"]["token"], "terms": ["grapple"], "from": 0 }),
    );
    assert_eq!(pages, json!({ "found": [], "next": null, "pages": 0 }));
    assert!(h
        .call(
            "reader_find_pages",
            json!({ "token": "0123456789abcdef0123456789abcdef", "terms": ["a"], "from": 0 })
        )
        .is_err());
    assert!(h
        .call(
            "reader_find",
            json!({ "token": "0123456789abcdef0123456789abcdef", "page": 0, "terms": ["a"] })
        )
        .is_err());

    // Not a full hash, or not in this library.
    assert_eq!(
        h.call(
            "reader_open_content",
            json!({ "hash": &comic[..12], "at": { "page": 0 } })
        )
        .unwrap_err(),
        json!("That isn't a full content hash.")
    );
    assert_eq!(
        h.call(
            "reader_open_content",
            json!({ "hash": format!("b3:{}", "ab".repeat(32)), "at": { "page": 0 } })
        )
        .unwrap_err(),
        json!("That file isn't in this library.")
    );

    // Replaced content opens the newest version, at the same page index (clamped).
    let old = hash_of(&h, "Changing v01", "Books/Changing v01.cbz");
    fs::write(
        root.join("Books/Changing v01.cbz"),
        cbz(&[("a.png", &png(20, 30)), ("b.png", &png(20, 30))]),
    )
    .unwrap();
    // Gone without a successor: missing.
    let lone = hash_of(&h, "Lone v01", "Books/Lone v01.cbz");
    fs::remove_file(root.join("Books/Lone v01.cbz")).unwrap();
    // Evicted to the cloud: the same size and time, its content still known.
    let cloudy = hash_of(&h, "Cloudy v01", "Books/Cloudy v01.cbz");
    let real = root.join("Books/Cloudy v01.cbz");
    let meta = fs::metadata(&real).unwrap();
    let stub = root.join("Books/.Cloudy v01.cbz.icloud");
    fs::write(&stub, vec![0u8; meta.len() as usize]).unwrap();
    fs::remove_file(&real).unwrap();
    fs::File::options()
        .write(true)
        .open(&stub)
        .unwrap()
        .set_modified(meta.modified().unwrap())
        .unwrap();
    h.ok("scan_start", json!({}));
    assert_eq!(h.wait_scan().last().unwrap()["phase"], "done");

    let out = h.ok(
        "reader_open_content",
        json!({ "hash": old, "at": { "page": 4 } }),
    );
    assert_eq!(out["state"], "open", "{out}");
    assert_eq!(out["newerVersion"], true);
    assert_eq!(out["book"]["path"], "Books/Changing v01.cbz");
    assert_eq!(out["book"]["pages"], 2);
    assert_eq!(out["at"], json!({ "page": 1 }));

    assert_eq!(
        h.call(
            "reader_open_content",
            json!({ "hash": lone, "at": { "page": 0 } })
        )
        .unwrap_err(),
        json!("That file is missing. It is no longer in the library, or it can't be found.")
    );

    let out = h.ok(
        "reader_open_content",
        json!({ "hash": cloudy, "at": { "page": 2 } }),
    );
    assert_eq!(out["state"], "online-only", "{out}");
    assert_eq!(out["uid"], uid_of(&h, "Cloudy v01"));
    assert_eq!(out["title"], "Cloudy v01");
    assert!(
        out.get("book").is_none(),
        "nothing opened, nothing downloaded"
    );

    // A session that is no longer the library on screen is refused.
    h.ok("library_close", json!({}));
    let reopened = h.ok("library_open", json!({ "root": h.pick(&root) }));
    h.wait_scan();
    assert_ne!(reopened["info"]["session"], session);
    assert_eq!(
        h.call(
            "reader_open_content",
            json!({ "session": session, "hash": comic, "at": { "page": 0 } })
        )
        .unwrap_err(),
        json!(
            "Another library was opened in the meantime, so nothing was changed. Please try again."
        )
    );
    let out = h.ok(
        "reader_open_content",
        json!({ "session": reopened["info"]["session"], "hash": comic, "at": { "page": 0 } }),
    );
    assert_eq!(out["state"], "open");
}

/// Indexing design §6.4, decided by the owner: opening a search hit or a citation is
/// looking something up, not reading. The reading status and the saved position stay as
/// they were on open, while paging and on close; opening the book normally still records
/// both.
#[test]
fn a_content_open_leaves_reading_progress_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let root = content_library(tmp.path());
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "comics");
    let title = "Changing v01";
    let uid = uid_of(&h, title);
    let hash = hash_of(&h, title, "Books/Changing v01.cbz");
    let row = |h: &Harness| h.ok("item_get", json!({ "uid": uid }));
    let progress = |token: &Value, page: u32, finished: bool| {
        json!({ "token": token, "position": {
            "position": page.to_string(), "page": page, "pages": 6,
            "fraction": f64::from(page + 1) / 6.0, "finished": finished,
        }})
    };
    assert_eq!(row(&h)["reading"], "unmarked");

    // Unmarked: a hit opens it, pages around, reaches the end, closes. Nothing changes.
    let out = h.ok(
        "reader_open_content",
        json!({ "hash": hash, "at": { "page": 3 } }),
    );
    assert_eq!(out["state"], "open", "{out}");
    assert_eq!(out["book"]["lookup"], true);
    assert_eq!(out["book"]["reading"], "unmarked");
    let token = out["book"]["token"].clone();
    for (page, finished) in [(3, false), (4, false), (5, true)] {
        let r = h.ok("reader_progress", progress(&token, page, finished));
        assert_eq!(r["reading"], "unmarked");
    }
    h.ok("reader_close", json!({ "token": token }));
    assert_eq!(row(&h)["reading"], "unmarked");
    assert_eq!(row(&h)["progress"], json!(null));

    // Opening it normally records the status and the position.
    let book = h.ok("reader_open", json!({ "uid": uid }));
    assert_eq!(book["lookup"], false);
    assert_eq!(book["reading"], "reading");
    assert_eq!(
        book["position"],
        json!(null),
        "nothing saved by the look-up"
    );
    let token = book["token"].clone();
    h.ok("reader_progress", progress(&token, 1, false));
    h.ok("reader_close", json!({ "token": token }));
    let saved = row(&h);
    assert_eq!(saved["reading"], "reading");
    assert!(
        (saved["progress"].as_f64().unwrap() - 2.0 / 6.0).abs() < 1e-6,
        "{saved}"
    );

    // Now in progress: another hit leaves the status and the saved place as they are.
    let out = h.ok(
        "reader_open_content",
        json!({ "hash": hash, "at": { "page": 5 } }),
    );
    let token = out["book"]["token"].clone();
    assert_eq!(out["book"]["reading"], "reading");
    let r = h.ok("reader_progress", progress(&token, 5, true));
    assert_eq!(r["reading"], "reading", "the end of a look-up is not read");
    h.ok("reader_close", json!({ "token": token }));
    let after = row(&h);
    assert_eq!(after["reading"], "reading");
    assert_eq!(after["progress"], saved["progress"]);
    let again = h.ok("reader_open", json!({ "uid": uid }));
    assert_eq!(again["position"], "1", "where the reading left off");
}

/// The core's fake PDF helper (`archivist-fake-render`: a file's `%%page <text>` lines
/// are its pages), built next to the test binaries by `cargo test --workspace`; a fake
/// PDFium library for it in `dir`.
fn fake_render(dir: &std::path::Path) -> Option<archivist_core::RenderConfig> {
    let name = format!("archivist-fake-render{}", std::env::consts::EXE_SUFFIX);
    let exe = std::env::current_exe().ok()?;
    let helper = exe
        .ancestors()
        .map(|d| d.join(&name))
        .find(|p| p.is_file())?;
    let pdfium = dir.join("pdfium.fake");
    fs::write(&pdfium, b"").ok()?;
    Some(archivist_core::RenderConfig::new(helper, pdfium))
}

/// Stops an indexing pass once `after` files are done.
struct StopAfter<'a> {
    after: u64,
    cancel: &'a std::sync::atomic::AtomicBool,
}

impl archivist_core::index::IndexSink for StopAfter<'_> {
    fn progress(&self, update: archivist_core::index::IndexProgress) {
        if update.done >= self.after {
            self.cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// Turn search inside files on for the library at `root` on this computer and index it
/// (at most about `after` files) with `render`, as the app's worker will.
fn index_library(
    root: &std::path::Path,
    render: Option<&archivist_core::RenderConfig>,
    after: u64,
) {
    use archivist_core::index;
    let library = archivist_core::ReadOnlyLibrary::open(root).unwrap();
    let switch = index::switch(library.id(), library.root());
    index::set_switch(
        library.id(),
        library.root(),
        index::Switch {
            enabled: true,
            ..switch
        },
    )
    .unwrap();
    let mut writer = index::TextIndex::open_writer(&library).unwrap();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let stop = StopAfter {
        after,
        cancel: &cancel,
    };
    index::Worker::new(&library, &mut writer, render)
        .run(&stop, &cancel)
        .unwrap();
}

fn pdf_pages(pages: &[&str]) -> String {
    let mut out = "%PDF-1.4\n".to_owned();
    for p in pages {
        out += &format!("%%page {p}\n");
    }
    out
}

/// Indexing design §2.2, §6: "Inside books" finds pages grouped by book, with the
/// browser's filters, a close spelling for a typo and "more in this book"; off until
/// turned on; a hit opens that file at its page.
#[test]
fn search_inside_finds_pages_grouped_by_book() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(render) = fake_render(tmp.path()) else {
        eprintln!("archivist-fake-render not built: skipped (run cargo test --workspace)");
        return;
    };
    let root = tmp.path().join("Rules");
    fs::create_dir_all(root.join("Core")).unwrap();
    fs::create_dir_all(root.join("Other")).unwrap();
    fs::write(
        root.join("Core/Core.pdf"),
        pdf_pages(&[
            "Contents.",
            "You can grapple a creature. A grapple ends when you move away.",
            "The ice dragon lair.",
            "More on how to grapple.",
            "Grapple and shove.",
            "Grapple once more.",
        ]),
    )
    .unwrap();
    fs::write(
        root.join("Core/Core - Maps.pdf"),
        pdf_pages(&["Maps.", "The frost giant citadel, carved from ice."]),
    )
    .unwrap();
    fs::write(
        root.join("Other/Bestiary.pdf"),
        pdf_pages(&["A dragon can grapple you."]),
    )
    .unwrap();
    let h = Harness::new(&tmp.path().join("config"));
    let info = h.create(&root, "ttrpg");
    let session = info["session"].clone();
    let query = |q: Value| h.ok("search_inside", json!({ "session": session, "query": q }));

    // Off until it is turned on for this library on this computer.
    assert_eq!(
        query(json!({ "text": "grapple" })),
        json!({ "state": "off" })
    );

    index_library(&root, Some(&render), u64::MAX);
    let found = query(json!({ "text": "grapple" }));
    assert_eq!(found["state"], "results", "{found}");
    assert_eq!(found["indexing"], json!(null), "all read: {found}");
    let books = found["books"].as_array().unwrap();
    let core = books
        .iter()
        .find(|b| b["pages"][0]["path"] == "Core/Core.pdf")
        .unwrap_or_else(|| panic!("{found}"));
    assert_eq!(core["pages"].as_array().unwrap().len(), 3, "best 3 pages");
    assert_eq!(core["morePages"], true);
    assert_eq!(core["onlineOnly"], false);
    let page = &core["pages"][0];
    assert_eq!(page["fileType"], "PDF");
    assert_eq!(page["copies"], 1);
    assert!(page["matches"].as_u64().unwrap() >= 1, "{page}");
    let hash = page["citation"]["hash"].as_str().unwrap().to_owned();
    assert!(hash.starts_with("b3:") && hash.len() == 67, "{hash}");
    assert_eq!(page["at"]["page"], page["citation"]["page"]);
    let [a, b] = [0, 1].map(|i| page["highlights"][0][i].as_u64().unwrap() as usize);
    let marked: String = page["snippet"]
        .as_str()
        .unwrap()
        .chars()
        .skip(a)
        .take(b - a)
        .collect();
    assert_eq!(marked.to_lowercase(), "grapple");

    // More in this book: the same query, that item only, every page.
    let more = query(json!({ "text": "grapple", "itemUid": core["itemUid"], "pagesPerBook": 500 }));
    assert_eq!(more["books"].as_array().unwrap().len(), 1, "{more}");
    let core_pages: Vec<&Value> = more["books"][0]["pages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["path"] == "Core/Core.pdf")
        .collect();
    assert_eq!(core_pages.len(), 4, "{more}");
    assert_eq!(more["books"][0]["morePages"], false);

    // The browser's filters: a reading status (and a bad one), a file type.
    let read = query(json!({ "text": "grapple", "reading": "read" }));
    assert_eq!(read["books"], json!([]));
    assert!(h
        .call(
            "search_inside",
            json!({ "query": { "text": "x", "reading": "skimmed" } })
        )
        .is_err());
    let epubs = query(json!({ "text": "grapple", "tags": ["f:EPUB"] }));
    assert_eq!(epubs["books"], json!([]));

    // A typo: the close spelling is searched instead, and said.
    let typo = query(json!({ "text": "citadle" }));
    assert_eq!(
        typo["corrections"],
        json!([{ "from": "citadle", "to": "citadel" }]),
        "{typo}"
    );
    assert_eq!(typo["books"][0]["pages"][0]["path"], "Core/Core - Maps.pdf");

    // The hit names that exact file and page, which is what `reader_open_content` opens
    // (`content_opens_the_exact_file_at_a_position`; no page renderer in these tests).
    let hit = &typo["books"][0]["pages"][0];
    assert_eq!(hit["at"], json!({ "page": 1 }));
    let title = typo["books"][0]["title"].as_str().unwrap();
    assert_eq!(
        hit["citation"]["hash"],
        hash_of(&h, title, "Core/Core - Maps.pdf")
    );

    // Nothing found, and a session that is not the one on screen.
    let none = query(json!({ "text": "xylophone" }));
    assert_eq!(none["books"], json!([]));
    assert!(h
        .call(
            "search_inside",
            json!({ "session": 999_999, "query": { "text": "grapple" } })
        )
        .is_err());
}

/// S15: on a catalog of several thousand items, with some files missing and some online
/// only, the first page, the next page sorted by size and the sidebar counts each come back
/// within a budget (they used to look every row up again over the whole catalog).
#[test]
fn a_large_library_answers_quickly() {
    use std::time::Instant;
    const ITEMS: usize = 4000;
    // Generous for a debug build on a slow runner: a page of 100 takes about 0.25 s here
    // (it took 4.4 s before).
    const BUDGET: Duration = Duration::from_millis(1500);
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Big");
    for d in 0..40 {
        fs::create_dir_all(root.join(format!("Shelf {d:02}"))).unwrap();
    }
    for i in 0..ITEMS {
        let bytes: Vec<u8> = (0..64 + i % 512)
            .map(|b| (b ^ i) as u8)
            .chain((i as u32).to_le_bytes())
            .collect();
        fs::write(
            root.join(format!("Shelf {:02}/Document {i:05}.pdf", i % 40)),
            bytes,
        )
        .unwrap();
    }
    for i in 0..20 {
        fs::write(
            root.join(format!("Shelf 00/.Cloud {i:02}.pdf.icloud")),
            b"stub",
        )
        .unwrap();
    }
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "custom");
    for i in 0..25 {
        fs::remove_file(root.join(format!("Shelf {:02}/Document {i:05}.pdf", i % 40))).unwrap();
    }
    h.ok("scan_start", json!({}));
    assert_eq!(h.wait_scan().last().unwrap()["phase"], "done");

    let timed_with = |budget: Duration, what: &str, cmd: &str, args: Value| {
        let start = Instant::now();
        let out = h.ok(cmd, args);
        let took = start.elapsed();
        println!("{what}: {took:?}");
        assert!(took < budget, "{what} took {took:?}");
        out
    };
    let timed = |what: &str, cmd: &str, args: Value| timed_with(BUDGET, what, cmd, args);
    let first = timed(
        "first page",
        "items_query",
        json!({ "query": { "limit": 100 } }),
    );
    assert_eq!(first["items"].as_array().unwrap().len(), 100);
    let total = first["total"].as_u64().unwrap();
    assert!(total >= ITEMS as u64, "{total}");
    let by_size = timed(
        "first page by size",
        "items_query",
        json!({ "query": { "sort": "size", "limit": 100 } }),
    );
    let next = timed(
        "next page by size",
        "items_query",
        json!({ "query": { "sort": "size", "limit": 100, "cursor": by_size["nextCursor"] } }),
    );
    let sizes: Vec<u64> = by_size["items"]
        .as_array()
        .unwrap()
        .iter()
        .chain(next["items"].as_array().unwrap())
        .map(|i| i["size"].as_u64().unwrap())
        .collect();
    assert!(
        sizes.windows(2).all(|w| w[0] >= w[1]),
        "largest first, across pages"
    );
    let stats = timed("sidebar counts", "library_stats", json!({}));
    assert_eq!(stats["missing"], 25, "{stats}");
    let missing = timed(
        "missing list",
        "items_query",
        json!({ "query": { "list": "missing", "limit": 100 } }),
    );
    assert_eq!(missing["total"], 25);
    assert!(missing["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["missing"] == true));
    let cloud = h.ok(
        "items_query",
        json!({ "query": { "search": "Cloud", "limit": 100 } }),
    );
    assert!(
        cloud["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["onlineOnly"] == true),
        "{cloud}"
    );

    // Search inside books (indexing design §9, phase 1a item 3), outside the state lock.
    // The catalog step covers every file, the index only part of them (the worker is
    // still reading: partial results and a note). Its own budget: the filter is resolved
    // over all 4,000 files, the coverage counted, then the index, snippets and places.
    const SEARCH_BUDGET: Duration = Duration::from_millis(2500);
    index_library(&root, fake_render(tmp.path()).as_ref(), 120);
    let found = timed_with(
        SEARCH_BUDGET,
        "search inside",
        "search_inside",
        json!({ "query": { "text": "text page" } }),
    );
    assert_eq!(found["state"], "results", "{found}");
    assert!(
        found["searched"].as_u64().unwrap() >= ITEMS as u64 - 25,
        "{found}"
    );
    assert!(!found["indexing"].is_null(), "still reading: {found}");
    timed_with(
        SEARCH_BUDGET,
        "search inside, filtered",
        "search_inside",
        json!({ "query": { "text": "text page", "place": [], "tags": ["f:PDF"] } }),
    );
}

/// Index events until the terminal one (`done` or `error`), or until `until` matches.
fn wait_index(rx: &mpsc::Receiver<Value>, until: impl Fn(&Value) -> bool) -> Vec<Value> {
    let mut seen = Vec::new();
    loop {
        let e = rx
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|_| panic!("index event; seen {seen:?}"));
        let stop = until(&e) || ["done", "error"].contains(&e["phase"].as_str().unwrap());
        seen.push(e);
        if stop {
            return seen;
        }
    }
}

#[test]
fn search_inside_books_is_scheduled_paused_and_stopped_with_the_library() {
    // No other test holds scans meanwhile (this one does, below).
    let _one = HOLD.lock().unwrap_or_else(|e| e.into_inner());
    let config = tempfile::tempdir().unwrap();
    let h = Harness::new(config.path());
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    h.app.listen_any(INDEX_EVENT, move |e| {
        let _ = tx
            .lock()
            .unwrap()
            .send(serde_json::from_str::<Value>(e.payload()).unwrap());
    });
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Core.pdf"), "%PDF-1.4\n%%page Grapple.\n").unwrap();
    fs::write(dir.path().join("Maps.pdf"), "%PDF-1.4\n%%page Citadel.\n").unwrap();
    let info = h.create(dir.path(), "ttrpg");
    let session = info["session"].clone();

    // Off by default: no pass after the scan, and the one-time prompt is due.
    let o = h.ok("index_overview", json!({}));
    assert_eq!(o["enabled"], false, "{o}");
    assert_eq!(o["prompt"], true, "{o}");
    assert_eq!(o["estimate"]["files"], 2, "{o}");
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());

    // Turned on: a pass runs at once. Without the PDF helper (tests) the PDFs wait.
    let o = h.ok("index_set_enabled", json!({ "on": true }));
    assert_eq!(o["enabled"], true, "{o}");
    assert_eq!(o["prompt"], false, "{o}");
    let events = wait_index(&rx, |_| false);
    let done = events.last().unwrap();
    assert_eq!(done["phase"], "done", "{events:?}");
    assert_eq!(done["session"], session);
    assert_eq!(done["noRenderer"], true, "{done}");
    assert_eq!(done["waiting"], 2, "{done}");
    assert!(events.iter().all(|e| e["session"] == session));
    assert_eq!(h.ok("index_overview", json!({}))["exists"], true);

    // The user's Pause: the pass after a scan waits until Resume.
    h.ok("index_pause", json!({ "paused": true }));
    h.ok("scan_start", json!({}));
    h.wait_scan();
    let events = wait_index(&rx, |e| e["phase"] == "paused");
    let paused = events.last().unwrap();
    assert_eq!(paused["phase"], "paused", "{events:?}");
    assert_eq!(paused["paused"], true, "{events:?}");
    assert!(h.ok("index_status", json!({})).is_object());
    h.ok("index_pause", json!({ "paused": false }));
    assert_eq!(wait_index(&rx, |_| false).last().unwrap()["phase"], "done");

    // A scan running in the app holds the pass back; the scan's end runs it again.
    hold_scans(true);
    h.ok("scan_start", json!({}));
    h.ok("index_set_enabled", json!({ "on": true }));
    let events = wait_index(&rx, |e| e["phase"] == "paused");
    hold_scans(false);
    assert_eq!(events.last().unwrap()["heldBy"], "scan", "{events:?}");
    h.wait_scan();
    assert_eq!(wait_index(&rx, |_| false).last().unwrap()["phase"], "done");

    // Turned off with Delete: the index is gone, indexing is off.
    let o = h.ok("index_set_enabled", json!({ "on": false, "delete": true }));
    assert_eq!(o["enabled"], false, "{o}");
    assert_eq!(o["exists"], false, "{o}");
    let list = h.ok("indexes_list", json!({}));
    assert!(
        !list["indexes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["current"] == true),
        "{list}"
    );
    h.ok("index_dismiss_prompt", json!({}));
    assert_eq!(h.ok("index_overview", json!({}))["prompt"], false);

    // Closing the library stops a waiting pass at once: the index lock is free and no
    // event of the closed library goes out.
    h.ok("index_set_enabled", json!({ "on": true }));
    wait_index(&rx, |_| false);
    h.ok("index_pause", json!({ "paused": true }));
    h.ok("scan_start", json!({}));
    h.wait_scan();
    wait_index(&rx, |e| e["phase"] == "paused");
    h.ok("library_close", json!({}));
    let reader = archivist_core::ReadOnlyLibrary::open(dir.path()).unwrap();
    drop(archivist_core::index::TextIndex::open_writer(&reader).unwrap());
    drop(reader);
    assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());

    // Forgetting it from Recent offers its index (only for libraries on the list).
    let root = dir.path().to_string_lossy().into_owned();
    let entry = h.ok("index_for_root", json!({ "root": root }));
    assert!(entry["bytes"].as_u64().unwrap() > 0, "{entry}");
    assert!(
        h.ok("index_delete_for_root", json!({ "root": root }))
            .as_u64()
            .unwrap()
            > 0
    );
    assert!(h.ok("index_for_root", json!({ "root": root })).is_null());
    let elsewhere = tempfile::tempdir().unwrap();
    assert!(h
        .call("index_delete_for_root", json!({ "root": elsewhere.path() }))
        .is_err());
}

/// Deleting the open library: refused while a scan runs (the library stays open), then
/// the session is closed, `.archivist` is gone and every file of the user is still there.
#[test]
fn deleting_the_library_closes_it_and_keeps_the_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Lib");
    fs::create_dir_all(&root).unwrap();
    fixture(&root);
    let read_all = |root: &std::path::Path| -> Vec<(std::path::PathBuf, Vec<u8>)> {
        walk(root)
            .into_iter()
            .map(|p| {
                let bytes = fs::read(&p).unwrap();
                (p, bytes)
            })
            .collect()
    };
    let files_before = read_all(&root);
    let h = Harness::new(&tmp.path().join("config"));
    let info = h.create(&root, "comics");
    let session = info["session"].clone();
    assert!(h.app.state::<RecentStore>().contains(&root));

    // A scan holds the library: refused, nothing changes.
    let held = hold();
    h.ok("scan_start", json!({ "session": session }));
    let _ = h.events.recv_timeout(Duration::from_secs(5));
    let busy = h
        .call("library_delete", json!({ "session": session }))
        .unwrap_err();
    assert!(busy.as_str().unwrap().contains("sorting"), "{busy}");
    drop(held);
    h.wait_scan();
    assert!(root.join(archivist_core::META_DIR).is_dir());

    // Another opening's session is refused.
    assert!(h
        .call("library_delete", json!({ "session": 999_999 }))
        .is_err());

    let deleted = h.ok("library_delete", json!({ "session": session }));
    assert_eq!(deleted["name"], "Lib");
    assert_eq!(deleted["error"], Value::Null, "{deleted}");
    assert_eq!(deleted["leftover"], Value::Null, "{deleted}");
    assert!(deleted["metaBytes"].as_u64().unwrap() > 0);
    assert!(!root.join(archivist_core::META_DIR).exists());
    assert_eq!(
        h.call("library_stats", json!({})).unwrap_err(),
        json!("No library is open")
    );
    assert!(!h.app.state::<RecentStore>().contains(&root));
    assert_eq!(read_all(&root), files_before);
    assert!(h.quiet(), "no events after the delete");
}

/// Every file under `root`, sorted.
fn walk(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                stack.push(path);
            } else {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// A library made in the app leaves its files where they are, and identifies its items all
/// the same; moving them is a setting.
#[test]
fn moving_files_is_opt_in() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Comics");
    comics_fixture(&root);
    let h = Harness::new(&tmp.path().join("config"));
    let info = h.create_with(&root, "comics", false);
    assert_eq!(info["organize"], false);
    let review = h.ok("library_stats", json!({}))["review"].clone();
    assert!(review.as_u64().unwrap() > 0);

    let mut settings = h.ok("settings_get", json!({}));
    assert_eq!(settings["filingMode"], "catalog-only");
    settings["filingMode"] = json!("move");
    let info = h.ok("settings_save", json!({ "settings": settings }));
    assert_eq!(info["organize"], true);
    assert_eq!(h.ok("library_stats", json!({}))["review"], review);
}

/// "Remove from library" forgets missing files and deletes items left without one.
#[test]
fn a_library_can_have_more_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, more) = (tmp.path().join("Movies"), tmp.path().join("More"));
    for (dir, name) in [(&root, "Heat (1995).mkv"), (&more, "Alien (1979).mkv")] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(name), name).unwrap();
    }
    let h = Harness::new(&tmp.path().join("config"));
    h.create_with(&root, "movies", false);
    assert_eq!(h.ok("library_folders", json!({})), json!([]));
    // Only a folder picked in the dialog.
    let add = json!({ "path": more });
    assert!(h.call("library_folder_add", add.clone()).is_err());
    allow(&h.app, more.clone());
    assert_eq!(h.ok("library_folder_add", add), "More");
    let done = h.wait_scan().pop().unwrap();
    assert!(done["unavailableFolders"].is_null(), "{done}");
    let folders = h.ok("library_folders", json!({}));
    assert_eq!(folders[0]["name"], "More");
    assert_eq!(folders[0]["available"], true);
    assert_eq!(folders[0]["items"], 1);
    assert_eq!(h.ok("library_stats", json!({}))["all"], 2);
    let page = h.ok("items_query", json!({ "query": { "folder": "More:" } }));
    assert_eq!(page["items"][0]["title"], "Alien");

    // Away: nothing is lost, and the scan says so.
    let away = tmp.path().join("Away");
    fs::rename(&more, &away).unwrap();
    h.ok("scan_start", json!({}));
    let done = h.wait_scan().pop().unwrap();
    assert_eq!(done["unavailableFolders"], json!(["More"]));
    assert_eq!(h.ok("library_stats", json!({}))["missing"], 0);
    assert_eq!(h.ok("library_folders", json!({}))[0]["available"], false);
    allow(&h.app, away.clone());
    h.ok(
        "library_folder_locate",
        json!({ "name": "More", "path": away }),
    );
    h.wait_scan();
    assert_eq!(h.ok("library_folders", json!({}))[0]["available"], true);

    let report = h.ok("library_folder_remove", json!({ "name": "More" }));
    assert_eq!(report, json!({ "items": 1, "files": 1 }));
    assert_eq!(h.ok("library_stats", json!({}))["all"], 1);
    assert!(away.join("Alien (1979).mkv").is_file());
}

#[test]
fn changed_files_are_noticed() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, more) = (tmp.path().join("Movies"), tmp.path().join("More"));
    for (dir, name) in [(&root, "Heat.1995.mkv"), (&more, "Alien.1979.mkv")] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(name), name).unwrap();
    }
    let h = Harness::new(&tmp.path().join("config"));
    let info = h.create(&root, "movies");
    let path = h.pick(&more);
    h.ok("library_folder_add", json!({ "path": path }));
    h.wait_scan();
    let noticed = || {
        let e = h
            .changed_events
            .recv_timeout(Duration::from_secs(20))
            .expect("noticed");
        assert_eq!(e["session"], info["session"]);
        h.ok("scan_start", json!({ "auto": true }));
        let done = h.wait_scan().pop().unwrap();
        assert_eq!(
            (&done["phase"], &done["auto"]),
            (&json!("done"), &json!(true))
        );
        done
    };
    let nothing = || {
        h.changed_events
            .recv_timeout(Duration::from_secs(6))
            .is_err()
    };
    // Organize moves files itself: the catalog knows.
    h.ok("proposal_accept_all", json!({ "minConfidence": 0.5 }));
    let plan = h.ok("plan_build", json!({}));
    h.ok("plan_apply", json!({ "planId": plan["id"], "exclude": [] }));
    assert!(more.join("Alien (1979)").is_dir());
    fs::write(root.join("notes.xyz"), "not a movie").unwrap();
    assert!(nothing(), "nothing a scan would see");

    // New in the additional folder, then gone again.
    fs::write(more.join("Dune (2021).mkv"), "dune").unwrap();
    assert_eq!(noticed()["newItems"], 1);
    fs::remove_file(more.join("Dune (2021).mkv")).unwrap();
    noticed();
    assert_eq!(h.ok("library_stats", json!({}))["missing"], 1);

    // Turned off in the settings.
    let mut settings = h.ok("settings_get", json!({}));
    settings["watch"] = json!(false);
    h.ok("settings_save", json!({ "settings": settings }));
    fs::write(more.join("Seven (1995).mkv"), "seven").unwrap();
    assert!(nothing());
}

#[test]
fn missing_items_can_be_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Comics");
    comics_fixture(&root);
    let h = Harness::new(&tmp.path().join("config"));
    h.create_with(&root, "comics", false);
    let all = h.ok("library_stats", json!({}))["all"].as_u64().unwrap();
    for rel in [
        "Image/Saga/Saga v01 (2012).cbz",
        "DC Comics/Batman/Batman v01.cbz",
    ] {
        fs::remove_file(root.join(rel)).unwrap();
    }
    h.ok("scan_start", json!({}));
    h.wait_scan();
    assert_eq!(h.ok("library_stats", json!({}))["missing"], 2);
    let missing = h.ok("items_query", json!({ "query": { "list": "missing" } }));
    let first = missing["items"][0]["uid"].clone();

    let report = h.ok("items_forget_missing", json!({ "uids": [first] }));
    assert_eq!(report, json!({ "items": 1, "files": 1 }));
    assert!(h.call("item_get", json!({ "uid": first })).is_err());
    let report = h.ok("items_forget_missing", json!({}));
    assert_eq!(report, json!({ "items": 1, "files": 1 }));
    let stats = h.ok("library_stats", json!({}));
    assert_eq!(
        (stats["missing"].clone(), stats["all"].as_u64().unwrap()),
        (json!(0), all - 2)
    );
}

/// Posters a look-up downloads reach the page as they arrive (`thumbs://ready`), before
/// the run is over.
#[test]
fn a_look_up_announces_posters_as_they_arrive() {
    use archivist_core::providers::{set_key_in, Approvals, MemorySecrets};
    use std::io::{BufRead, BufReader, Write};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Movies");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("Heat (1995).mkv"), b"heat").unwrap();

    // TMDB, as far as one film needs it.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let first = lines.next().unwrap().unwrap();
            for line in lines {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            let (kind, body) = if first.contains("/images/heat.jpg") {
                let mut png = std::io::Cursor::new(Vec::new());
                image::DynamicImage::new_rgb8(40, 60)
                    .write_to(&mut png, image::ImageFormat::Png)
                    .unwrap();
                ("image/png", png.into_inner())
            } else if first.contains("/3/search/movie") {
                let found = json!({ "results": [{ "id": 949, "title": "Heat", "release_date": "1995-12-15", "popularity": 60.0 }] });
                ("application/json", found.to_string().into_bytes())
            } else {
                let film = json!({ "title": "Heat", "release_date": "1995-12-15", "poster_path": "/heat.jpg" });
                ("application/json", film.to_string().into_bytes())
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });

    let h = Harness::new(&tmp.path().join("config"));
    // Never this user's approval file or keychain.
    let env = archivist_core::ProviderEnv::new(
        Approvals::at(tmp.path().join("approvals.json")),
        Arc::new(MemorySecrets::new()),
    );
    set_key_in(
        env.secrets.as_ref(),
        &origin,
        "0123456789abcdef0123456789abcdef",
    )
    .unwrap();
    provider_env(&h.app, env);
    h.create(&root, "movies");
    let path = root.join(".archivist").join("library.toml");
    let text = fs::read_to_string(&path).unwrap();
    let base = text.split("\n[providers]").next().unwrap();
    fs::write(
        &path,
        format!("{base}\n[providers]\nenabled = [\"tmdb\"]\n\n[providers.tmdb]\nkind = \"tmdb\"\nendpoint = \"{origin}\"\n"),
    )
    .unwrap();
    confirm_lookups(&h.app, true);
    let list = h.ok("providers_list", json!({}));
    let hash = lookup(&list, "tmdb")["configHash"].clone();
    h.ok(
        "provider_allow",
        json!({ "id": "tmdb", "configHash": hash }),
    );

    h.ok("providers_run", json!({ "scope": { "kind": "all" } }));
    let events = h.wait_providers();
    let done = events.last().unwrap();
    assert_eq!(done["phase"], "done", "{events:?}");
    assert_eq!(done["result"]["covers"], 1, "{done}");
    // Sent before the terminal event, so it is already here.
    let ready: Vec<Value> = h
        .thumb_events
        .try_iter()
        .flat_map(|e| e["items"].as_array().unwrap().clone())
        .collect();
    assert_eq!(ready.len(), 1, "{ready:?}");
    let poster = std::path::PathBuf::from(ready[0]["thumb"].as_str().unwrap());
    assert!(poster.is_file(), "{ready:?}");
    assert!(ready[0]["thumbLarge"].is_string(), "{ready:?}");
    // The same item and picture the list shows.
    let page = h.ok(
        "items_query",
        json!({ "query": { "list": "all", "limit": 10 } }),
    );
    let item = &page["items"][0];
    assert_eq!(
        (&item["uid"], &item["thumb"]),
        (&ready[0]["uid"], &ready[0]["thumb"]),
        "{page}"
    );
}

/// Cleaning up what Organize left behind: find, look, clean.
#[test]
fn leftover_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("lib");
    fs::create_dir_all(root.join("Nothing/here")).unwrap();
    fs::write(root.join("Nothing/Thumbs.db"), b"thumbs").unwrap();
    fs::create_dir_all(root.join("Mine")).unwrap();
    fs::write(root.join("Mine/song.m4a"), b"song").unwrap();
    let h = Harness::new(&tmp.path().join("config"));
    h.create(&root, "movies");

    let clean = json!({ "folders": ["Nothing", "Mine"], "files": ["Mine/song.m4a"] });
    assert!(h.call("leftovers_clean", clean.clone()).is_err());
    let found = h.ok("leftovers_find", json!({}));
    assert_eq!(found["folders"].as_array().unwrap().len(), 1, "{found}");
    assert_eq!(found["folders"][0]["path"], "Nothing");
    assert_eq!(found["folders"][0]["kind"], "system");

    // Only files that were found are shown.
    let look = |path: &str| h.call("leftovers_preview", json!({ "path": path }));
    assert_eq!(look("Nothing/Thumbs.db").unwrap()["text"], "thumbs");
    assert!(look("Mine/song.m4a").is_err());

    // And only they go, whatever is asked for.
    let done = h.ok("leftovers_clean", clean);
    assert_eq!((&done["folders"], &done["files"]), (&json!(1), &json!(0)));
    assert!(!root.join("Nothing").exists());
    assert!(root.join("Mine/song.m4a").is_file());
    let found = h.ok("leftovers_find", json!({}));
    assert_eq!(found["folders"], json!([]));
}
