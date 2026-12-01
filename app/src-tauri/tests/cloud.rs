//! Downloading online-only files and freeing up space through the IPC layer, with a fake
//! cloud client (`archivist_core::cloud::testing::FakeCloud`): online-only files are
//! iCloud stubs, which the scan recognizes on every platform. Nothing here touches a
//! real cloud folder.

use archivist_app_lib::testing::{
    allow, cloud_backend, with_commands, RecentStore, CLOUD_EVENT, SCAN_EVENT,
};
use archivist_core::cloud::{testing::FakeCloud, CloudOptions};
use serde_json::{json, Value};
use std::{
    fs,
    path::Path,
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};
use tauri::{
    ipc::{CallbackFn, InvokeBody},
    test::{get_ipc_response, mock_builder, mock_context, noop_assets, MockRuntime, INVOKE_KEY},
    webview::InvokeRequest,
    App, Listener, Manager, WebviewWindow, WebviewWindowBuilder,
};

const SAGA_1: &[u8] = b"Saga volume one, not really a comic archive";
const SAGA_2: &[u8] = b"Saga volume two, a little longer than volume one";

struct Harness {
    app: App<MockRuntime>,
    webview: WebviewWindow<MockRuntime>,
    scans: mpsc::Receiver<Value>,
    cloud: mpsc::Receiver<Value>,
    fake: Arc<FakeCloud>,
}

impl Harness {
    fn new(config: &Path, fake: FakeCloud) -> Harness {
        let app = with_commands(mock_builder())
            .build(mock_context(noop_assets()))
            .unwrap();
        archivist_core::home::isolate_for_tests();
        app.manage(RecentStore::in_dir(config));
        let fake = Arc::new(fake);
        cloud_backend(
            &app,
            fake.clone(),
            CloudOptions {
                poll: Duration::from_millis(5),
                settle: Duration::from_millis(200),
                free_up_wait: Duration::from_secs(5),
            },
        );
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
        let scans = listen(SCAN_EVENT);
        let cloud = listen(CLOUD_EVENT);
        let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Harness {
            app,
            webview,
            scans,
            cloud,
            fake,
        }
    }

    fn call(&self, cmd: &str, args: Value) -> Result<Value, Value> {
        get_ipc_response(
            &self.webview,
            InvokeRequest {
                cmd: cmd.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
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

    fn until_terminal(rx: &mpsc::Receiver<Value>, what: &str) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let e = rx
                .recv_timeout(Duration::from_secs(30))
                .unwrap_or_else(|_| panic!("{what} event"));
            let terminal = e["phase"] != "running"
                && ["done", "cancelled", "error"].contains(&e["phase"].as_str().unwrap());
            seen.push(e);
            if terminal {
                return seen;
            }
        }
    }

    fn wait_scan(&self) -> Vec<Value> {
        Self::until_terminal(&self.scans, "scan")
    }

    fn wait_cloud(&self) -> Vec<Value> {
        Self::until_terminal(&self.cloud, "cloud")
    }

    /// A comics library at `root`, first scan done.
    fn create(&self, root: &Path) {
        allow(&self.app, root.to_owned());
        self.ok(
            "library_create",
            json!({ "root": root.to_string_lossy(), "name": "Lib", "kind": "comics" }),
        );
        let done = self.wait_scan();
        assert_eq!(done.last().unwrap()["phase"], "done", "{done:?}");
    }

    fn find(&self, title: &str) -> Value {
        let page = self.ok(
            "items_query",
            json!({ "query": { "list": "all", "search": title } }),
        );
        let uid = page["items"][0]["uid"].clone();
        self.ok("item_get", json!({ "uid": uid }))
    }
}

fn library(tmp: &Path, fake: &FakeCloud, online_only: &[&str]) -> std::path::PathBuf {
    let root = tmp.join("Comics");
    fs::create_dir_all(root.join("Image/Saga")).unwrap();
    fs::write(root.join("Image/Saga/Saga v01.cbz"), SAGA_1).unwrap();
    fs::write(root.join("Image/Saga/Saga v02.cbz"), SAGA_2).unwrap();
    for rel in online_only {
        fake.dehydrate(&root.join(rel)).unwrap();
    }
    root
}

#[test]
fn download_hydrates_a_placeholder_item_and_keeps_its_decisions() {
    let tmp = tempfile::tempdir().unwrap();
    // Slow enough for progress events in between (they go out a few times a second).
    let fake = FakeCloud {
        chunk: 8,
        delay: Duration::from_millis(60),
        ..FakeCloud::new()
    };
    let root = library(tmp.path(), &fake, &["Image/Saga/Saga v02.cbz"]);
    let h = Harness::new(&tmp.path().join("config"), fake);
    h.create(&root);

    let item = h.find("Saga v02");
    let uid = item["uid"].clone();
    assert_eq!(item["onlineOnly"], true);
    assert_eq!(
        item["cloud"],
        json!({ "download": SAGA_2.len(), "freeUp": null, "useFinder": false })
    );
    // Decisions made while it is online-only.
    h.ok(
        "item_assign_path",
        json!({ "uid": uid, "names": ["Image", "Saga"] }),
    );
    h.ok(
        "item_tag_add",
        json!({ "uid": uid, "facet": "genre", "name": "Space opera" }),
    );
    h.ok(
        "item_set_reading",
        json!({ "uid": uid, "reading": "reading" }),
    );

    // The notice's "Download all": total size and the free space on the drive.
    let plan = h.ok(
        "cloud_plan",
        json!({ "action": "download", "scope": { "kind": "online-only" } }),
    );
    assert_eq!(plan["files"], 1, "{plan}");
    assert_eq!(plan["items"], 1);
    assert_eq!(plan["bytes"], SAGA_2.len());
    assert!(plan["freeBytes"].as_u64().unwrap() > 0, "{plan}");
    assert_eq!(plan["inUseCount"], 0);

    h.ok(
        "cloud_start",
        json!({ "action": "download", "scope": { "kind": "items", "uids": [uid] } }),
    );
    let events = h.wait_cloud();
    let first = &events[0];
    assert_eq!(first["phase"], "running");
    assert_eq!(first["action"], "download");
    assert_eq!(first["waiting"], json!([uid]));
    assert_eq!(first["bytesTotal"], SAGA_2.len());
    // While it arrives: the item and how far.
    assert!(
        events
            .iter()
            .any(|e| e["current"]["uid"] == uid && e["bytesDone"].as_u64().unwrap() > 0),
        "{events:?}"
    );
    let end = events.last().unwrap();
    assert_eq!(end["phase"], "done", "{end}");
    assert_eq!(
        (end["filesDone"].clone(), end["failed"].clone()),
        (json!(1), json!(0))
    );
    assert_eq!(end["waiting"], json!([]));
    assert_eq!(end["bytesDone"], SAGA_2.len());
    assert_eq!(
        fs::read(root.join("Image/Saga/Saga v02.cbz")).unwrap(),
        SAGA_2
    );
    assert!(h.ok("cloud_status", json!({})).is_null());

    // The rescan follows by itself: the same item, now a normal one.
    let scan = h.wait_scan();
    assert_eq!(scan.last().unwrap()["phase"], "done", "{scan:?}");
    let after = h.ok("item_get", json!({ "uid": uid }));
    assert_eq!(after["onlineOnly"], false, "{after}");
    assert_eq!(after["files"][0]["state"], "present");
    assert_ne!(after["files"][0]["hash"], "");
    let names: Vec<&str> = after["path"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Image", "Saga"]);
    assert_eq!(after["reading"], "reading");
    assert!(after["tags"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "Space opera"));
    assert_eq!(
        after["cloud"],
        json!({ "download": null, "freeUp": SAGA_2.len(), "useFinder": false })
    );
    let calls = h.fake.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "keep");
}

#[test]
fn free_up_makes_an_item_online_only_and_keeps_place_tags_and_progress() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new();
    let root = library(tmp.path(), &fake, &[]);
    let h = Harness::new(&tmp.path().join("config"), fake);
    h.create(&root);

    let item = h.find("Saga v01");
    let uid = item["uid"].clone();
    assert_eq!(item["onlineOnly"], false);
    assert_eq!(item["cloud"]["freeUp"], SAGA_1.len());
    h.ok(
        "item_assign_path",
        json!({ "uid": uid, "names": ["Image", "Saga"] }),
    );
    h.ok(
        "item_tag_add",
        json!({ "uid": uid, "facet": "genre", "name": "Space opera" }),
    );
    h.ok(
        "item_set_reading",
        json!({ "uid": uid, "reading": "reading" }),
    );
    let other = h.find("Saga v02")["uid"].clone();

    // Both volumes: one is being read, so the confirmation asks once more.
    let scope = json!({ "kind": "items", "uids": [uid, other] });
    let plan = h.ok("cloud_plan", json!({ "action": "free-up", "scope": scope }));
    assert_eq!(plan["files"], 2, "{plan}");
    assert_eq!(plan["bytes"], SAGA_1.len() + SAGA_2.len());
    assert_eq!(plan["freeBytes"], json!(null));
    assert_eq!(plan["inUseCount"], 1);
    assert_eq!(plan["inUse"], json!(["Saga v01"]));

    h.ok(
        "cloud_start",
        json!({ "action": "free-up", "scope": scope }),
    );
    let end = h.wait_cloud().last().cloned().unwrap();
    assert_eq!(end["phase"], "done", "{end}");
    assert_eq!(end["filesDone"], 2);
    assert_eq!(end["bytesDone"], SAGA_1.len() + SAGA_2.len());
    assert_eq!(h.wait_scan().last().unwrap()["phase"], "done");

    let after = h.ok("item_get", json!({ "uid": uid }));
    assert_eq!(after["onlineOnly"], true, "{after}");
    assert_eq!(after["files"][0]["state"], "pending");
    assert_eq!(after["path"].as_array().unwrap().len(), 2);
    assert_eq!(after["reading"], "reading");
    assert!(after["tags"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "Space opera"));
    assert_eq!(after["cloud"]["download"], SAGA_1.len());
    assert_eq!(after["cloud"]["freeUp"], json!(null));
    // Nothing left to free up.
    let err = h
        .call(
            "cloud_start",
            json!({ "action": "free-up", "scope": scope }),
        )
        .unwrap_err();
    assert_eq!(err, "There's nothing here to free up.");
}

#[test]
fn a_download_can_be_stopped_and_only_one_runs_at_a_time() {
    let tmp = tempfile::tempdir().unwrap();
    // The first file stays on its way until the download is cancelled: no race with the
    // download finishing first.
    let fake = FakeCloud {
        hold_fetch: std::sync::atomic::AtomicBool::new(true),
        ..FakeCloud::new()
    };
    let root = library(
        tmp.path(),
        &fake,
        &["Image/Saga/Saga v01.cbz", "Image/Saga/Saga v02.cbz"],
    );
    let h = Harness::new(&tmp.path().join("config"), fake);
    h.create(&root);

    let all = json!({ "kind": "online-only" });
    h.ok("cloud_start", json!({ "action": "download", "scope": all }));
    let running = h.cloud.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(running["phase"], "running");
    assert_eq!(running["filesTotal"], 2);
    assert_eq!(running["waiting"].as_array().unwrap().len(), 2);
    let busy = h
        .call("cloud_start", json!({ "action": "free-up", "scope": all }))
        .unwrap_err();
    assert!(
        busy.as_str().unwrap().contains("already downloading"),
        "{busy}"
    );
    assert_eq!(h.ok("cloud_status", json!({}))["phase"], "running");

    // Cancel once the first file is on its way (the run reports "running" before it asks
    // the cloud for anything, so a cancel could otherwise come first). The time limit only
    // ends a broken run.
    let asked = std::time::Instant::now();
    while h.fake.calls.lock().unwrap().is_empty() {
        assert!(
            asked.elapsed() < Duration::from_secs(10),
            "the download never started"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    h.ok("cloud_cancel", json!({}));
    let end = h.wait_cloud().last().cloned().unwrap();
    assert_eq!(end["phase"], "cancelled", "{end}");
    assert_eq!(end["filesDone"], 0);
    assert_eq!(end["waiting"].as_array().unwrap().len(), 2);
    // The file that was arriving went back to online-only; nothing changed, no rescan.
    assert!(!root.join("Image/Saga/Saga v01.cbz").exists());
    assert!(root.join("Image/Saga/.Saga v01.cbz.icloud").exists());
    assert!(h.scans.recv_timeout(Duration::from_millis(400)).is_err());
    let calls: Vec<&str> = h.fake.calls.lock().unwrap().iter().map(|c| c.0).collect();
    assert_eq!(calls, ["keep", "free-up"]);
}
