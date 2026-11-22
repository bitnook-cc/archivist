//! `archivist index`, `search` and `page` while the library is open elsewhere (here: a
//! writing `Library` in this test process, holding the lock and the stamp, as the app
//! does). PDF text comes from the core's fake helper (`archivist-fake-render`: a file's
//! `%%page <text>` lines are its pages), found next to the `archivist` binary when the
//! workspace's binaries are built (`cargo test --workspace`).

use archivist_core::{Library, NoProgress};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
};

fn fake_helper() -> Option<PathBuf> {
    let exe = Path::new(env!("CARGO_BIN_EXE_archivist"));
    let helper = exe.with_file_name(format!(
        "archivist-fake-render{}",
        std::env::consts::EXE_SUFFIX
    ));
    helper.is_file().then_some(helper)
}

fn archivist(args: &[&str], dir: &Path, helper: &Path, pdfium: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_archivist"))
        .args(args)
        .current_dir(dir)
        .env("ARCHIVIST_RENDER_HELPER", helper)
        .env("ARCHIVIST_PDFIUM", pdfium)
        .output()
        .unwrap()
}

fn ok(out: &std::process::Output) -> String {
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout.clone()).unwrap()
}

#[test]
fn index_search_and_page_work_while_the_library_is_open_elsewhere() {
    archivist_core::home::isolate_for_tests();
    let Some(helper) = fake_helper() else {
        eprintln!("archivist-fake-render not built: skipped (run cargo test --workspace)");
        return;
    };
    let tools = tempfile::tempdir().unwrap();
    let pdfium = tools.path().join("pdfium.fake");
    fs::write(&pdfium, b"").unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("Core")).unwrap();
    fs::write(
        dir.path().join("Core/Core.pdf"),
        "%PDF-1.4\n%%page Contents.\n%%page You can grapple a creature.\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("Core/Core - Maps.pdf"),
        "%PDF-1.4\n%%page Maps.\n%%page The frost giant citadel, carved from ice.\n",
    )
    .unwrap();
    let mut library = Library::create(dir.path(), "Test", "ttrpg").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let root = dir.path();
    let run = |args: &[&str]| archivist(args, root, &helper, &pdfium);

    // Off by default: search has no index yet, indexing asks to be turned on.
    let out = run(&["search", "grapple"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--on"));
    let out = run(&["index"]);
    assert!(!out.status.success());

    let report: serde_json::Value =
        serde_json::from_str(&ok(&run(&["index", "--on", "--json"]))).unwrap();
    assert_eq!(report["indexed"], 2, "{report}");
    assert_eq!(report["pages"], 4);

    let status: serde_json::Value =
        serde_json::from_str(&ok(&run(&["index", "--status", "--json"]))).unwrap();
    assert_eq!(status["enabled"], true);
    assert_eq!(status["indexed"], 2);
    assert_eq!(status["eligible"], 2);
    assert_eq!(status["engine"], "fts5");

    let found: serde_json::Value =
        serde_json::from_str(&ok(&run(&["search", "\"frost giant citadel\"", "--json"]))).unwrap();
    let books = found["books"].as_array().unwrap();
    assert_eq!(books.len(), 1, "{found}");
    let hit = &books[0]["pages"][0];
    assert_eq!(hit["path"], "Core/Core - Maps.pdf");
    assert_eq!(hit["citation"]["page"], 1);
    let cite = hit["citation"]["cite"].as_str().unwrap().to_owned();
    assert!(cite.starts_with("b3:") && cite.ends_with("#p=1"), "{cite}");
    assert_eq!(cite.len(), 3 + 64 + 4);
    // What the app's "Inside books" shows: the label, matched words, snippet ranges, file
    // type, duplicates, the place, and whether files are still being read.
    assert_eq!(hit["citation"]["hash"].as_str().unwrap().len(), 67);
    assert!(hit["citation"].get("label").is_some(), "{hit}");
    assert_eq!(hit["matches"], 3, "{hit}");
    assert_eq!(hit["media_type"], "application/pdf");
    assert_eq!(hit["copies"], 1);
    assert_eq!(hit["online_only"], false);
    assert_eq!(hit["highlights"].as_array().unwrap().len(), 3, "{hit}");
    assert!(books[0]["place"].is_array(), "{found}");
    assert_eq!(found["indexing"], serde_json::Value::Null, "{found}");
    assert_eq!(found["corrections"], serde_json::json!([]));

    // Text output, filters, a misspelling.
    let text = ok(&run(&["search", root.to_str().unwrap(), "grappling"]));
    assert!(text.contains("grapple"), "{text}");
    assert!(text.contains("Core/Core.pdf"), "{text}");
    let text = ok(&run(&["search", "grapple", "--type", "epub"]));
    assert!(text.contains("Nothing found"), "{text}");
    let text = ok(&run(&["search", "grappel"]));
    assert!(text.contains("instead of \"grappel\""), "{text}");

    // The stored page, by hash and page or by citation.
    let page: serde_json::Value =
        serde_json::from_str(&ok(&run(&["page", &cite, "--json"]))).unwrap();
    assert!(page["text"].as_str().unwrap().contains("citadel"), "{page}");
    assert_eq!(page["citation"]["cite"], cite.as_str());
    assert_eq!(page["path"], "Core/Core - Maps.pdf");
    assert_eq!(page["item_uid"], books[0]["item_uid"]);
    let hash = cite.split('#').next().unwrap();
    let text = ok(&run(&["page", &hash[..12], "1"]));
    assert!(text.contains("citadel"), "{text}");

    // A second `index` while one holds the index lock is refused.
    {
        let reader = archivist_core::ReadOnlyLibrary::open(root).unwrap();
        let _writer = archivist_core::index::TextIndex::open_writer(&reader).unwrap();
        let out = run(&["index"]);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("try again later"));
        // Search needs no lock.
        ok(&run(&["search", "grapple"]));
    }

    ok(&run(&["index", "--off"]));
    let status: serde_json::Value =
        serde_json::from_str(&ok(&run(&["index", "--status", "--json"]))).unwrap();
    assert_eq!(status["enabled"], false);

    // Managing indexes: the estimate, the list of every index here, turning off with
    // Delete, removing unused text.
    let estimate: serde_json::Value =
        serde_json::from_str(&ok(&run(&["index", "--estimate", "--json"]))).unwrap();
    assert_eq!(estimate["files"], 2, "{estimate}");
    assert!(estimate["bytes"].as_u64().unwrap() > 0);
    let purged: serde_json::Value =
        serde_json::from_str(&ok(&run(&["index", "--purge-unused", "--json"]))).unwrap();
    assert_eq!(purged["purged"], 0);
    let list: serde_json::Value =
        serde_json::from_str(&ok(&run(&["index", "--list", "--json"]))).unwrap();
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0]["name"], "Test");
    assert_eq!(list[0]["enabled"], false);
    assert!(ok(&run(&["index", "--list"])).contains("Test"));
    let text = ok(&run(&["index", "--off", "--delete"]));
    assert!(text.contains("deleted"), "{text}");
    let list: serde_json::Value =
        serde_json::from_str(&ok(&run(&["index", "--list", "--json"]))).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 0);
    assert!(
        !run(&["index", "--delete"]).status.success(),
        "--delete needs --off"
    );
    // The writer kept the library the whole time.
    library.ensure_owner().unwrap();
}
