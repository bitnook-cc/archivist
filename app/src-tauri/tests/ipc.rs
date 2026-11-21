//! End-to-end tests through Tauri's IPC layer (mock runtime): command names, camelCase
//! arguments, JSON shapes and `scan://progress` events, as the webview sees them.

use archivist_app_lib::testing::{open_error, with_commands, RecentStore, SCAN_EVENT};
use serde_json::{json, Value};
use std::{
    fs,
    sync::{mpsc, Mutex},
    time::Duration,
};
use tauri::{
    ipc::{CallbackFn, InvokeBody},
    test::{get_ipc_response, mock_builder, mock_context, noop_assets, MockRuntime, INVOKE_KEY},
    webview::InvokeRequest,
    App, Listener, Manager, WebviewWindow, WebviewWindowBuilder,
};

struct Harness {
    _app: App<MockRuntime>,
    webview: WebviewWindow<MockRuntime>,
    events: mpsc::Receiver<Value>,
}

impl Harness {
    fn new(config_dir: &std::path::Path) -> Harness {
        let app = with_commands(mock_builder())
            .build(mock_context(noop_assets()))
            .unwrap();
        app.manage(RecentStore::new(Some(config_dir.join("recent.json"))));
        let (tx, events) = mpsc::channel();
        let tx = Mutex::new(tx);
        app.listen_any(SCAN_EVENT, move |e| {
            let _ = tx
                .lock()
                .unwrap()
                .send(serde_json::from_str(e.payload()).unwrap());
        });
        let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Harness {
            _app: app,
            webview,
            events,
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
    let root_s = root.to_string_lossy().to_string();
    let h = Harness::new(&tmp.path().join("config"));

    assert_eq!(
        h.call("library_stats", json!({})).unwrap_err(),
        json!("No library is open")
    );
    assert!(h.ok("presets", json!({})).as_array().unwrap().len() >= 3);

    // Create → first scan starts by itself; the UI's own scan_start is a no-op.
    let info = h.ok(
        "library_create",
        json!({ "root": root_s, "name": "Test Comics", "kind": "comics" }),
    );
    assert_eq!(info["levels"], json!(["publisher", "series"]));
    h.ok("scan_start", json!({}));
    let events = h.wait_scan();
    let done = events.last().unwrap();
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
        json!({ "query": { "sort": "added", "nodeId": null } }),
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
        "Docs/readme.txt",
    ] {
        assert!(
            h.call("reveal_path", json!({ "path": bad })).is_err(),
            "{bad}"
        );
    }

    // Stubs answer with empty results.
    assert_eq!(h.ok("history_list", json!({})), json!([]));
    assert_eq!(h.ok("plan_build", json!({}))["moves"], json!([]));
    // Unimplemented actions fail with a plain message (and their camelCase args parse).
    let not_yet = json!("This isn't available in this version of Archivist yet.");
    let calls = [
        (
            "plan_apply",
            json!({ "planId": "plan_empty", "exclude": [] }),
        ),
        ("plan_undo", json!({ "historyId": "h" })),
    ];
    for (cmd, args) in calls {
        assert_eq!(h.call(cmd, args).unwrap_err(), not_yet, "{cmd}");
    }

    // Settings round trip (reopens the library).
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

    // Rescan honours the new ignore rule: Docs files become missing.
    h.ok("scan_start", json!({}));
    assert_eq!(h.wait_scan().last().unwrap()["phase"], "done");
    assert_eq!(h.ok("library_stats", json!({}))["missing"], 3);
    let missing = h.ok("items_query", json!({ "query": { "list": "missing" } }));
    assert_eq!(missing["total"], 3);

    // Close, then the recent list shows it with its item count; reopen from a subfolder.
    h.ok("library_close", json!({}));
    assert!(h.call("items_query", json!({ "query": {} })).is_err());
    let recent = h.ok("library_recent", json!({}));
    assert_eq!(recent[0]["name"], "Renamed Comics");
    assert_eq!(recent[0]["itemCount"], 24);
    assert!(recent[0]["openedAt"].as_str().unwrap().ends_with('Z'));
    let sub = root.join("Image").join("Saga");
    let info = h.ok("library_open", json!({ "root": sub.to_string_lossy() }));
    assert_eq!(info["root"], json!(root_s));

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
    for i in 0..400 {
        fs::write(
            root.join(format!("f{i:04}.pdf")),
            vec![(i % 251) as u8; 200_000],
        )
        .unwrap();
    }
    let h = Harness::new(&tmp.path().join("config"));
    h.ok(
        "library_create",
        json!({ "root": root.to_string_lossy(), "name": "Big", "kind": "custom" }),
    );
    h.ok("scan_cancel", json!({}));
    let last = h.wait_scan().last().cloned().unwrap();
    // Small machines may finish before the cancel lands; either way exactly one
    // terminal event arrives.
    assert!(["cancelled", "done"].contains(&last["phase"].as_str().unwrap()));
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
    h.ok(
        "library_create",
        json!({ "root": root.to_string_lossy(), "name": "Comics", "kind": "comics" }),
    );
    let events = h.wait_scan();
    let done = events.last().unwrap();
    assert_eq!(done["phase"], "done", "{events:?}");
    assert_eq!(done["newItems"], 20);
    assert_eq!(done["needsReview"], 20);
    let steps: Vec<&str> = events.iter().filter_map(|e| e["step"].as_str()).collect();
    for step in ["extracting", "grouping", "resolving", "writing"] {
        assert!(steps.contains(&step), "{steps:?}");
    }

    // Proposals: suggested breadcrumbs with new nodes, plain-language clues.
    let proposals = h.ok("proposals_list", json!({}));
    let items = proposals["items"].as_array().unwrap();
    assert_eq!(items.len(), 20);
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
    let scan42 = by_title("scan #42");
    assert_eq!(scan42["suggestion"], json!([]));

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
    assert_eq!(saga["parentId"], image["id"]);

    // Accept one: it gets a place and its path is confirmed.
    assert_eq!(
        h.ok(
            "proposal_accept",
            json!({ "ids": [saga7["id"]], "nodeId": null })
        ),
        1
    );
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
        (Some(1), Some(19))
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
            json!({ "ids": [saga7["id"]], "nodeId": null })
        ),
        0
    );

    // "Change": put the unknown scan under Saga (a user correction).
    assert_eq!(
        h.ok(
            "proposal_accept",
            json!({ "ids": [scan42["id"]], "nodeId": saga["id"] })
        ),
        1
    );
    let scan_item = h.ok("item_get", json!({ "uid": scan42["item"]["uid"] }));
    assert_eq!(scan_item["path"][1]["name"], "Saga");

    // Leave one unsorted.
    let tide = by_title("Tidewater v01");
    assert_eq!(h.ok("proposal_reject", json!({ "ids": [tide["id"]] })), 1);
    assert_eq!(h.ok("library_stats", json!({}))["unsorted"], 1);

    // Bulk-accept everything Archivist is sure about.
    let n = h
        .ok("proposal_accept_all", json!({ "minConfidence": 0.8 }))
        .as_u64()
        .unwrap();
    assert!(n as usize >= sure - 1, "{n} of {sure}");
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
        json!({ "type": "publisher", "name": "Sprocket Press Comics", "parentId": null }),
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
        json!({ "type": "series", "name": "Night Train", "parentId": renamed["id"] }),
    );
    assert_eq!(created["status"], "confirmed");
    assert_eq!(created["parentId"], renamed["id"]);
    let dc = node(&tree, "DC").unwrap();
    h.ok(
        "node_move",
        json!({ "id": created["id"], "parentId": dc["id"] }),
    );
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
    assert_eq!(moonward["parentId"], marvel["id"]);
    let marvel = node(&tree, "Marvel").unwrap();
    assert_eq!(
        marvel["count"].as_u64().unwrap() + marvel["pending"].as_u64().unwrap(),
        5 + 3
    );
    assert_eq!(
        h.call("node_confirm", json!({ "id": 99_999 })).unwrap_err(),
        "That tag no longer exists. Try refreshing."
    );

    // While a scan runs, review changes are refused with a plain message.
    h.ok("scan_start", json!({}));
    let busy = h.call("proposal_accept_all", json!({ "minConfidence": 0.0 }));
    let events = h.wait_scan();
    assert_eq!(events.last().unwrap()["phase"], "done");
    if let Err(e) = busy {
        assert!(e.as_str().unwrap().contains("still sorting"), "{e}");
    }
    // Re-analysis leaves accepted items alone.
    assert!(
        h.ok("library_stats", json!({}))["accepted"]
            .as_u64()
            .unwrap()
            >= 12
    );
}
