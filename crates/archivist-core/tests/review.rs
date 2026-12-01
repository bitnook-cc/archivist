//! Regression tests for the findings in `docs/review.md` (one test per reproduced
//! finding, named after its id).

use archivist_core::{
    backup, stamp, AssignOptions, Error, ItemFilter, Library, LibraryConfig, LibraryWarning,
    NoProgress, OpenOptions, PlanScope, ScanConfig, ScanReport, Suggestion, SuggestionFilter,
    META_DIR,
};
use serde_json::Map;
use std::{fs, path::Path, sync::atomic::AtomicBool};
use tempfile::TempDir;

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn library(kind: &str, files: &[&str]) -> (TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    for rel in files {
        write(dir.path(), rel, format!("content of {rel}").as_bytes());
    }
    let lib = Library::create(dir.path(), "Test", kind).unwrap();
    (dir, lib)
}

fn scan(lib: &mut Library) -> ScanReport {
    let report = lib.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    report
}

fn analyze(lib: &mut Library) {
    lib.analyze(&NoProgress, &AtomicBool::new(false)).unwrap();
}

fn uid_of(lib: &Library, rel: &str) -> String {
    lib.catalog()
        .location_get(rel)
        .unwrap()
        .unwrap_or_else(|| panic!("no location {rel}"))
        .item_uid
        .unwrap()
}

fn suggestion(lib: &Library, rel: &str) -> Suggestion {
    lib.catalog()
        .suggestion_get(&uid_of(lib, rel))
        .unwrap()
        .unwrap_or_else(|| panic!("no suggestion for {rel}"))
}

fn path_names(s: &Suggestion) -> String {
    s.path
        .iter()
        .map(|n| n.name.as_str())
        .collect::<Vec<_>>()
        .join("/")
}

fn all_suggestions(lib: &Library) -> Vec<(String, String, Option<String>, f64)> {
    let page = lib
        .catalog()
        .suggestions_list(&SuggestionFilter::default(), None, 1000)
        .unwrap();
    let mut out: Vec<_> = page
        .suggestions
        .iter()
        .map(|s| {
            (
                s.uid.clone(),
                path_names(s),
                s.fields.get("title").map(|t| t.to_string()),
                s.confidence,
            )
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn search(lib: &Library, text: &str) -> usize {
    let filter = ItemFilter {
        text: Some(text.into()),
        ..ItemFilter::default()
    };
    lib.catalog().items_count(&filter).unwrap() as usize
}

fn set_scan(dir: &TempDir, lib: Library, scan: ScanConfig) -> Library {
    drop(lib);
    let path = dir.path().join(META_DIR).join("library.toml");
    let mut config: LibraryConfig = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    config.scan = scan;
    fs::write(&path, toml::to_string(&config).unwrap()).unwrap();
    Library::open(dir.path()).unwrap()
}

#[test]
fn c1_rejected_name_can_be_used_again() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library("ttrpg", &["a.pdf", "b.pdf"]);
    scan(&mut lib);
    let (a, b) = (uid_of(&lib, "a.pdf"), uid_of(&lib, "b.pdf"));
    let id = lib
        .catalog_mut()
        .node_create("system", None, "Foo", "proposed")
        .unwrap();
    lib.catalog_mut().node_reject(id).unwrap();
    lib.item_assign_path(&a, &["Foo", "Core Rules", "A"], Map::new())
        .unwrap();
    lib.item_assign_path(&b, &["Foo", "Core Rules", "B"], Map::new())
        .unwrap();
    let foo = lib.catalog().node_find("system", None, "Foo").unwrap();
    assert!(foo.is_some());
    // The explicit choice cleared the rejection: a direct create conflicts plainly.
    let err = lib
        .catalog_mut()
        .node_create("system", None, "Foo", "proposed")
        .unwrap_err();
    assert!(matches!(err, Error::Conflict(_)), "{err}");

    // A user can re-create a rejected name.
    let bar = lib
        .catalog_mut()
        .node_create("system", None, "Bar", "proposed")
        .unwrap();
    lib.catalog_mut().node_reject(bar).unwrap();
    lib.catalog_mut()
        .node_create("system", None, "Bar", "confirmed")
        .unwrap();
}

#[test]
fn c1_rejection_is_scoped_by_parent() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "Marvel/Annual/Annual v01.cbz", b"marvel annual");
    write(dir.path(), "DC/Annual/Annual v01.cbz", b"dc annual");
    let mut lib = Library::create(dir.path(), "Comics", "comics").unwrap();
    scan(&mut lib);
    analyze(&mut lib);
    let dc_before = suggestion(&lib, "DC/Annual/Annual v01.cbz");
    assert_eq!(path_names(&dc_before), "DC/Annual");
    let marvel = lib
        .catalog()
        .node_find("publisher", None, "Marvel")
        .unwrap()
        .unwrap();
    let annual = lib
        .catalog()
        .node_find("series", Some(marvel), "Annual")
        .unwrap()
        .unwrap();
    lib.catalog_mut().node_reject(annual).unwrap();
    analyze(&mut lib);
    let dc_after = suggestion(&lib, "DC/Annual/Annual v01.cbz");
    assert_eq!(path_names(&dc_after), "DC/Annual");
    assert_eq!(dc_after.confidence, dc_before.confidence);
    let marvel_now = lib
        .catalog()
        .suggestion_get(&uid_of(&lib, "Marvel/Annual/Annual v01.cbz"))
        .unwrap();
    assert!(marvel_now.is_none_or(|s| path_names(&s) != "Marvel/Annual"));
}

#[test]
fn c2_reanalysis_is_stable() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library(
        "ttrpg",
        &[
            "Kingdoms of Ash/Kingdoms of Ash - Core Rulebook.pdf",
            "Kingdoms of Ash/Adventures/Lost Mine.pdf",
            "Kingdoms of Ash/Bestiary/Monsters of Ash.pdf",
        ],
    );
    scan(&mut lib);
    analyze(&mut lib);
    let first = all_suggestions(&lib);
    let tree_first = lib.catalog().ontology_tree().unwrap();
    analyze(&mut lib);
    assert_eq!(all_suggestions(&lib), first);
    assert_eq!(lib.catalog().ontology_tree().unwrap(), tree_first);
    // No item crosses the bulk-accept threshold without a confirmed or seeded node:
    // "Kingdoms of Ash" is only proposed, so only a seeded category can carry it.
    for s in lib
        .catalog()
        .suggestions_list(&SuggestionFilter::default(), None, 100)
        .unwrap()
        .suggestions
    {
        if s.confidence >= archivist_core::HIGH_CONFIDENCE {
            // Second review: also within one run, where round two sees the nodes
            // round one proposed. Categories are the only seeded names here.
            assert!(
                s.path
                    .iter()
                    .any(|n| n.status == "confirmed" || n.type_id == "category"),
                "{} at {} with only proposed nodes",
                path_names(&s),
                s.confidence
            );
        }
    }
}

#[test]
fn c3_unplaced_items_stay_in_the_inbox() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library(
        "comics",
        &[
            "x1.cbz",
            "scan0002.cbz",
            "Downloads/Saga v01.cbz",
            "Image/Saga/Saga v02.cbz",
        ],
    );
    scan(&mut lib);
    analyze(&mut lib);
    for rel in ["x1.cbz", "scan0002.cbz"] {
        let item = lib.catalog().item_get(&uid_of(&lib, rel)).unwrap().unwrap();
        assert_eq!(item.item.status, "inbox", "{rel}");
    }
    let placed = lib
        .catalog()
        .item_get(&uid_of(&lib, "Image/Saga/Saga v02.cbz"))
        .unwrap()
        .unwrap();
    assert_eq!(placed.item.status, "proposed");
    let placeable = lib
        .catalog()
        .suggestions_list(&SuggestionFilter::default(), None, 100)
        .unwrap()
        .suggestions
        .iter()
        .filter(|s| !s.path.is_empty())
        .count();
    assert!(placeable >= 1);
    assert_eq!(lib.catalog_mut().accept_all(0.0).unwrap(), placeable);
}

#[test]
fn c4_edition_is_recognized_in_a_short_path() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library("ttrpg", &["a.pdf", "b.pdf"]);
    scan(&mut lib);
    let a = uid_of(&lib, "a.pdf");
    let leaf = lib
        .item_assign_path(&a, &["D&D", "5e", "Adventures"], Map::new())
        .unwrap()
        .unwrap();
    let path: Vec<(String, String)> = lib
        .catalog()
        .node_path(leaf)
        .unwrap()
        .into_iter()
        .map(|n| (n.type_id, n.name))
        .collect();
    assert_eq!(
        path,
        [
            ("system".into(), "D&D".into()),
            ("edition".into(), "5e".into()),
            ("category".into(), "Adventures".into())
        ]
    );
    let item = lib.catalog().item_get(&a).unwrap().unwrap();
    assert!(item.fields.get("product").is_none(), "{:?}", item.fields);

    let b = uid_of(&lib, "b.pdf");
    let leaf = lib
        .item_assign_path(&b, &["D&D", "Adventures", "Curse of Strahd"], Map::new())
        .unwrap()
        .unwrap();
    let names: Vec<String> = lib
        .catalog()
        .node_path(leaf)
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert_eq!(names, ["D&D", "Adventures"]);
    assert_eq!(
        lib.catalog().item_get(&b).unwrap().unwrap().item.title,
        "Curse of Strahd"
    );
}

#[test]
fn c5_excluded_files_are_not_missing() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut lib) = library("comics", &["A/one.cbz", "A/two.pdf", "B/three.cbz"]);
    scan(&mut lib);
    let pdf = uid_of(&lib, "A/two.pdf");
    let mut lib = set_scan(
        &dir,
        lib,
        ScanConfig {
            extensions: vec!["cbz".into()],
            ignore: vec![],
        },
    );
    let report = scan(&mut lib);
    assert_eq!((report.removed, report.excluded), (0, 1));
    // Kept, marked excluded (review C29), not missing.
    let location = lib.catalog().location_get("A/two.pdf").unwrap().unwrap();
    assert_eq!(location.state, "excluded");
    assert_eq!(lib.catalog().stats().unwrap().locations_missing, 0);

    // A new ignore glob, the same way.
    let mut lib = set_scan(
        &dir,
        lib,
        ScanConfig {
            extensions: vec!["cbz".into()],
            ignore: vec!["B".into()],
        },
    );
    let report = scan(&mut lib);
    assert_eq!((report.removed, report.excluded), (0, 1));
    assert_eq!(lib.catalog().stats().unwrap().locations_missing, 0);

    // Included again: back, and still the same item.
    let mut lib = set_scan(&dir, lib, ScanConfig::default());
    let report = scan(&mut lib);
    assert_eq!((report.added, report.excluded, report.removed), (0, 0, 0));
    assert_eq!(uid_of(&lib, "A/two.pdf"), pdf);
    assert_eq!(lib.catalog().stats().unwrap().items, 3);
}

#[test]
fn c6_correction_does_not_reroute_similar_items_without_opt_in() {
    archivist_core::home::isolate_for_tests();
    for teach in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        for n in 1..=3 {
            write(
                dir.path(),
                &format!("Marvel/Marvel Masterworks v0{n}.cbz"),
                format!("mm{n}").as_bytes(),
            );
        }
        let mut lib = Library::create(dir.path(), "Comics", "comics").unwrap();
        scan(&mut lib);
        analyze(&mut lib);
        let v1 = uid_of(&lib, "Marvel/Marvel Masterworks v01.cbz");
        let options = AssignOptions {
            teach: if teach {
                vec!["Marvel Masterworks".into()]
            } else {
                vec![]
            },
        };
        lib.item_assign_path_with(&v1, &["Marvel", "X-Men"], Map::new(), &options)
            .unwrap();
        analyze(&mut lib);
        for n in 2..=3 {
            let s = suggestion(&lib, &format!("Marvel/Marvel Masterworks v0{n}.cbz"));
            let want = if teach {
                "Marvel/X-Men"
            } else {
                "Marvel/Marvel Masterworks"
            };
            assert_eq!(path_names(&s), want, "teach={teach}");
        }
    }
}

#[test]
fn c8_search_covers_the_hierarchy() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library("comics", &["Downloads/x1.cbz"]);
    scan(&mut lib);
    let uid = uid_of(&lib, "Downloads/x1.cbz");
    lib.item_assign_path(&uid, &["Marvel", "Daredevil"], Map::new())
        .unwrap();
    assert_eq!(search(&lib, "x1"), 1);
    assert_eq!(search(&lib, "Marvel"), 1);
    assert_eq!(search(&lib, "Daredevil"), 1);
    let node = lib
        .catalog()
        .node_resolve_path(&["Marvel", "Daredevil"])
        .unwrap()
        .unwrap();
    lib.catalog_mut()
        .node_rename(node, "Man Without Fear")
        .unwrap();
    assert_eq!(search(&lib, "without fear"), 1);
    // The old name stays an alias, so it is still found.
    assert_eq!(search(&lib, "Daredevil"), 1);
}

#[test]
fn c9_late_additions_join_an_accepted_product() {
    archivist_core::home::isolate_for_tests();
    let base = "D&D/5e/Adventures/Curse of Strahd";
    let (dir, mut lib) = library("ttrpg", &[&format!("{base}/Curse of Strahd.pdf")]);
    scan(&mut lib);
    analyze(&mut lib);
    assert_eq!(lib.catalog_mut().accept_all(0.0).unwrap(), 1);
    // (A late map would be a part of its own: design §6.5.)
    write(dir.path(), &format!("{base}/Art/castle.jpg"), b"castle");
    write(
        dir.path(),
        &format!("{base}/Curse of Strahd - Errata.pdf"),
        b"errata",
    );
    scan(&mut lib);
    analyze(&mut lib);
    let stats = lib.catalog().stats().unwrap();
    let titles: Vec<String> = lib
        .catalog()
        .items_query(&ItemFilter::default(), None, 10)
        .unwrap()
        .items
        .into_iter()
        .map(|i| format!("{} {}", i.title, i.status))
        .collect();
    assert_eq!(stats.items, 1, "{titles:?}");
    let uid = uid_of(&lib, &format!("{base}/Curse of Strahd.pdf"));
    let item = lib.catalog().item_get(&uid).unwrap().unwrap();
    assert_eq!(item.blobs.len(), 3);
    assert_eq!(item.item.status, "accepted");
    assert!(item.blobs[0].preferred && item.blobs[0].role == "main");
}

#[test]
fn c11_find_accepts_relative_paths() {
    archivist_core::home::isolate_for_tests();
    let (dir, _lib) = library("comics", &["Marvel/a.cbz"]);
    let cwd = std::env::current_dir().unwrap();
    // Relative to the current directory: resolve through an absolute base.
    let rel = pathdiff(dir.path().join("Marvel").as_path(), &cwd);
    if let Some(rel) = rel {
        assert_eq!(
            Library::find(&rel).map(|p| p.canonicalize().unwrap()),
            Some(dir.path().canonicalize().unwrap())
        );
    }
    let dotted = dir.path().join("Marvel").join(".");
    assert_eq!(
        Library::find(dotted).map(|p| p.canonicalize().unwrap()),
        Some(dir.path().canonicalize().unwrap())
    );
}

/// `path` relative to `base` when both are on the same drive.
fn pathdiff(path: &Path, base: &Path) -> Option<std::path::PathBuf> {
    let path: Vec<_> = path.components().collect();
    let base: Vec<_> = base.components().collect();
    if path.first() != base.first() {
        return None;
    }
    let common = path.iter().zip(&base).take_while(|(a, b)| a == b).count();
    let mut out = std::path::PathBuf::new();
    for _ in common..base.len() {
        out.push("..");
    }
    for c in &path[common..] {
        out.push(c);
    }
    Some(out)
}

#[test]
fn c12_renamed_folder_is_not_reread() {
    archivist_core::home::isolate_for_tests();
    let files: Vec<String> = (1..=5).map(|n| format!("A/file{n}.cbz")).collect();
    let refs: Vec<&str> = files.iter().map(String::as_str).collect();
    let (dir, mut lib) = library("comics", &refs);
    scan(&mut lib);
    fs::rename(dir.path().join("A"), dir.path().join("B")).unwrap();
    let report = scan(&mut lib);
    assert_eq!((report.renamed, report.hashed), (5, 0));
    assert_eq!(lib.catalog().stats().unwrap().items, 5);
}

#[test]
fn c14_empty_files_are_skipped() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    for rel in ["A/one.pdf", "B/two.pdf", "C/three.pdf"] {
        write(dir.path(), rel, b"");
    }
    let mut lib = Library::create(dir.path(), "Comics", "comics").unwrap();
    let report = scan(&mut lib);
    assert_eq!(report.skipped_empty, 3);
    let stats = lib.catalog().stats().unwrap();
    assert_eq!(
        (stats.items, stats.blobs, stats.duplicate_groups),
        (0, 0, 0)
    );
}

#[test]
fn c15_catalog_of_another_library_is_refused() {
    archivist_core::home::isolate_for_tests();
    let (a, lib_a) = library("comics", &[]);
    let (b, lib_b) = library("comics", &[]);
    drop((lib_a, lib_b));
    let catalog = |d: &TempDir| d.path().join(META_DIR).join("catalog.sqlite3");
    fs::copy(catalog(&a), catalog(&b)).unwrap();
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(format!("{}{suffix}", catalog(&b).display()));
    }
    assert!(matches!(
        Library::open(b.path()),
        Err(Error::WrongCatalog { .. })
    ));
}

#[test]
fn d2_machine_stamp() {
    archivist_core::home::isolate_for_tests();
    let (dir, lib) = library("comics", &[]);
    let meta = dir.path().join(META_DIR);
    let ours = stamp::read(&meta).unwrap();
    assert_eq!(ours.machine_id, stamp::machine_id());
    drop(lib);
    assert!(
        stamp::read(&meta).is_none(),
        "clean close removes the stamp"
    );

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let foreign = |heartbeat: i64| {
        let text = serde_json::json!({
            "machine_id": "other-machine",
            "host": "LAPTOP-2",
            "opened": heartbeat,
            "heartbeat": heartbeat,
        });
        fs::write(meta.join(stamp::STAMP_FILE), text.to_string()).unwrap();
    };
    // Fresh foreign stamp: refused, naming the machine.
    foreign(now - 30);
    let err = Library::open(dir.path()).unwrap_err();
    assert!(matches!(&err, Error::OpenElsewhere { host, .. } if host == "LAPTOP-2"));
    assert!(err.to_string().contains("LAPTOP-2"), "{err}");
    // The override works.
    let lib = Library::open_with(dir.path(), OpenOptions { force: true }).unwrap();
    assert!(matches!(
        lib.warnings().first(),
        Some(LibraryWarning::TookOver { .. })
    ));
    drop(lib);
    // A stale stamp is taken over.
    foreign(now - stamp::STALE_AFTER_SECS - 5);
    let mut lib = Library::open(dir.path()).unwrap();
    lib.heartbeat().unwrap();
    assert_eq!(stamp::read(&meta).unwrap().machine_id, stamp::machine_id());
    drop(lib);
    assert!(stamp::read(&meta).is_none());

    // Conflict copies of the catalog are reported.
    fs::write(
        meta.join("catalog (conflicted copy 2026-11-21).sqlite3"),
        b"x",
    )
    .unwrap();
    let lib = Library::open(dir.path()).unwrap();
    assert!(lib.warnings().contains(&LibraryWarning::ConflictCopy {
        file: "catalog (conflicted copy 2026-11-21).sqlite3".into()
    }));
}

#[test]
fn d3_snapshots_restore_a_damaged_catalog() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut lib) = library("ttrpg", &["a.pdf", "b.pdf"]);
    let root = dir.path().to_owned();
    scan(&mut lib);
    let (a, b) = (uid_of(&lib, "a.pdf"), uid_of(&lib, "b.pdf"));
    lib.item_assign_path(&a, &["D&D", "5e", "Adventures", "A"], Map::new())
        .unwrap();
    let dnd = lib
        .catalog()
        .node_find("system", None, "D&D")
        .unwrap()
        .unwrap();
    lib.catalog_mut()
        .alias_add(dnd, "Dungeons and Dragons")
        .unwrap();
    let junk = lib
        .catalog_mut()
        .node_create("system", None, "Junk", "proposed")
        .unwrap();
    lib.catalog_mut().node_reject(junk).unwrap();
    drop(lib);

    // Opening takes a snapshot (the session above changed things); opening again
    // without changes does not.
    let lib = Library::open(&root).unwrap();
    assert!(lib.opened_snapshot().is_some());
    drop(lib);
    let lib = Library::open(&root).unwrap();
    assert!(lib.opened_snapshot().is_none());
    let count = lib.backups().unwrap().len();
    drop(lib);

    // Damage the catalog.
    let catalog = root.join(META_DIR).join("catalog.sqlite3");
    fs::write(&catalog, b"this is not a database at all, sorry").unwrap();
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(format!("{}{suffix}", catalog.display()));
    }
    assert!(matches!(
        Library::open(&root),
        Err(Error::CatalogDamaged { .. })
    ));
    let latest = backup::list(&root).unwrap()[0].id.clone();
    backup::restore(&root, &latest).unwrap();
    let mut lib = Library::open(&root).unwrap();
    assert_eq!(lib.backups().unwrap().len(), count);
    let item = lib.catalog().item_get(&a).unwrap().unwrap();
    assert_eq!(item.item.status, "accepted");
    let aliases = lib.catalog().node_get(dnd).unwrap().unwrap().aliases;
    assert!(aliases.contains(&"dungeons and dragons".to_owned()));
    let rejected = lib
        .catalog()
        .node_find("system", None, "Junk")
        .unwrap()
        .is_none();
    assert!(rejected);
    assert!(lib.catalog().item_get(&b).unwrap().is_some());
    scan(&mut lib);

    // Retention keeps the configured number.
    let mut config = lib.config().clone();
    config.backups.keep = 2;
    lib.save_config(config).unwrap();
    for n in 0..4 {
        lib.catalog_mut()
            .node_create("system", None, &format!("S{n}"), "proposed")
            .unwrap();
        drop(lib);
        lib = Library::open(&root).unwrap();
    }
    assert_eq!(lib.backups().unwrap().len(), 2);
}

#[test]
fn d4_plan_lists_duplicates_left_in_place() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "in/a.cbz", b"same");
    write(dir.path(), "copy/a.cbz", b"same");
    let mut lib = Library::create(dir.path(), "Comics", "comics").unwrap();
    scan(&mut lib);
    let uid = uid_of(&lib, "in/a.cbz");
    let mut fields = Map::new();
    fields.insert("volume".into(), 1.into());
    lib.item_assign_path(&uid, &["Image", "Saga"], fields)
        .unwrap();
    let plan = lib.plan(&PlanScope::All).unwrap();
    assert_eq!(plan.moves.len(), 1);
    assert_eq!(plan.duplicates.len(), 1);
    assert_ne!(plan.duplicates[0].path, plan.moves[0].from);
}

#[test]
fn c3_review_repro_leaves_all_three_in_the_inbox() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library(
        "comics",
        &["x1.cbz", "scan0002.cbz", "Downloads/Saga v01.cbz"],
    );
    scan(&mut lib);
    assert_eq!(lib.catalog().stats().unwrap().items_inbox, 3);
    analyze(&mut lib);
    let stats = lib.catalog().stats().unwrap();
    let placed = lib
        .catalog()
        .suggestions_list(&SuggestionFilter::default(), None, 100)
        .unwrap()
        .suggestions
        .iter()
        .filter(|s| !s.path.is_empty())
        .count() as u64;
    assert_eq!(stats.items_inbox, 3 - placed);
}

#[test]
fn c10_cancel_takes_effect_within_an_extraction_batch() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    for n in 0..64 {
        write(
            dir.path(),
            &format!("p/{n:03}.pdf"),
            format!("%PDF-1.4 not really a pdf {n}").as_bytes(),
        );
    }
    let mut lib = Library::create(dir.path(), "Books", "ttrpg").unwrap();
    scan(&mut lib);
    // PDF details are read by the PDF helper (here the fake one).
    lib.set_renderer(Some(archivist_core::RenderConfig::new(
        env!("CARGO_BIN_EXE_archivist-fake-render"),
        "pdfium",
    )));
    let cancel = AtomicBool::new(false);
    let sink = |p: archivist_core::AnalysisProgress| {
        if p.phase == archivist_core::AnalysisPhase::Extracting {
            cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    };
    let report = lib.analyze(&sink, &cancel).unwrap();
    assert!(report.cancelled);
    assert!(report.extract.content < 64, "{}", report.extract.content);
}

/// The suggested fields of an item, for passing on to an assignment.
fn suggested_fields(lib: &Library, rel: &str) -> Map<String, serde_json::Value> {
    match suggestion(lib, rel).fields {
        serde_json::Value::Object(map) => map,
        _ => Map::new(),
    }
}

#[test]
fn placing_one_volume_suggests_its_siblings() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library(
        "comics",
        &[
            "Black Cloak/Black Cloak - Vol 01.pdf",
            "Black Cloak/Black Cloak - Vol 02.pdf",
        ],
    );
    scan(&mut lib);
    analyze(&mut lib);
    // No publisher anywhere: nothing to place either volume under yet.
    let v02 = "Black Cloak/Black Cloak - Vol 02.pdf";
    assert!(suggestion(&lib, v02).path.is_empty());

    let v01 = uid_of(&lib, "Black Cloak/Black Cloak - Vol 01.pdf");
    let fields = suggested_fields(&lib, "Black Cloak/Black Cloak - Vol 01.pdf");
    lib.item_assign_path(&v01, &["Image", "Black Cloak"], fields)
        .unwrap();

    // The sibling follows at once, without another scan or analysis.
    let s = suggestion(&lib, v02);
    assert_eq!(path_names(&s), "Image/Black Cloak");
    assert!(s.confidence >= 0.5, "{}", s.confidence);
    assert_eq!(s.fields["title"], "Black Cloak v02");
    let item = lib.catalog().item_get(&uid_of(&lib, v02)).unwrap().unwrap();
    assert_eq!(item.item.status, "proposed");
}

#[test]
fn accepting_through_the_catalog_then_refreshing_suggests_siblings() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library("comics", &["Saga v01.cbz", "Saga v02.cbz"]);
    scan(&mut lib);
    analyze(&mut lib);
    let leaf = lib
        .catalog_mut()
        .node_create("publisher", None, "Image", "confirmed")
        .unwrap();
    let series = lib
        .catalog_mut()
        .node_create("series", Some(leaf), "Saga", "confirmed")
        .unwrap();
    let v01 = uid_of(&lib, "Saga v01.cbz");
    lib.catalog_mut()
        .item_assign(&v01, Some(series), &Map::new())
        .unwrap();
    lib.refresh_suggestions().unwrap();
    assert_eq!(path_names(&suggestion(&lib, "Saga v02.cbz")), "Image/Saga");
}

#[test]
fn loose_issues_need_only_a_publisher_then_follow_the_first() {
    archivist_core::home::isolate_for_tests();
    let names = [
        "The Invisibles v1 001 [Morrison & Yeowell].cbr",
        "The Invisibles v1 002 [Morrison & Yeowell].cbr",
        "The Invisibles v1 09.cbr",
    ];
    let (_dir, mut lib) = library("comics", &names);
    scan(&mut lib);
    analyze(&mut lib);
    for name in names {
        let s = suggestion(&lib, name);
        // No place yet, but the clue names the series that needs a publisher.
        assert!(s.path.is_empty(), "{name}");
        assert!(
            s.reasons
                .iter()
                .any(|r| r.level == "series" && r.value == "The Invisibles"),
            "{name}: {:?}",
            s.reasons
        );
    }
    let first = uid_of(&lib, names[0]);
    let fields = suggested_fields(&lib, names[0]);
    lib.item_assign_path(&first, &["Vertigo", "The Invisibles"], fields)
        .unwrap();
    let second = suggestion(&lib, names[1]);
    assert_eq!(path_names(&second), "Vertigo/The Invisibles");
    assert_eq!(second.fields["title"], "The Invisibles v01 #2");
    assert_eq!(
        path_names(&suggestion(&lib, names[2])),
        "Vertigo/The Invisibles"
    );

    // Accepted, the issues file side by side without colliding.
    lib.catalog_mut().accept_all(0.0).unwrap();
    let plan = lib.plan(&PlanScope::All).unwrap();
    assert!(plan.collisions.is_empty(), "{:?}", plan.collisions);
    let mut targets: Vec<&str> = plan.moves.iter().map(|m| m.to.as_str()).collect();
    targets.sort_unstable();
    assert_eq!(
        targets,
        [
            "Vertigo/The Invisibles/The Invisibles v01 #001.cbr",
            "Vertigo/The Invisibles/The Invisibles v01 #002.cbr",
            "Vertigo/The Invisibles/The Invisibles v01 #009.cbr",
        ]
    );
}

#[test]
fn volume_subtitles_survive_organizing() {
    archivist_core::home::isolate_for_tests();
    let rel = "Locke & Key/Locke & Key - Vol 02 - Head Games.epub";
    let (_dir, mut lib) = library("comics", &[rel, "Locke & Key/Locke & Key v03.epub"]);
    scan(&mut lib);
    analyze(&mut lib);
    let fields = suggested_fields(&lib, rel);
    assert_eq!(fields["subtitle"], "Head Games");
    lib.item_assign_path(&uid_of(&lib, rel), &["IDW", "Locke & Key"], fields)
        .unwrap();
    lib.catalog_mut().accept_all(0.0).unwrap();
    let plan = lib.plan(&PlanScope::All).unwrap();
    let mut targets: Vec<&str> = plan.moves.iter().map(|m| m.to.as_str()).collect();
    targets.sort_unstable();
    assert_eq!(
        targets,
        [
            "IDW/Locke & Key/Locke & Key v02 - Head Games.epub",
            "IDW/Locke & Key/Locke & Key v03.epub",
        ]
    );
}

#[test]
fn a_placement_can_be_taken_back() {
    archivist_core::home::isolate_for_tests();
    let rel = "Black Cloak/Black Cloak - Vol 01.pdf";
    let (_dir, mut lib) = library("comics", &[rel, "Black Cloak/Black Cloak - Vol 02.pdf"]);
    scan(&mut lib);
    analyze(&mut lib);
    let uid = uid_of(&lib, rel);
    lib.item_assign_path(&uid, &["Image", "Black Cloak"], suggested_fields(&lib, rel))
        .unwrap();
    lib.item_unplace(&uid).unwrap();
    let item = lib.catalog().item_get(&uid).unwrap().unwrap();
    assert_ne!(item.item.status, "accepted");
    // Undecided again, it gets a suggestion like any other (the place still exists).
    assert_eq!(path_names(&suggestion(&lib, rel)), "Image/Black Cloak");
    // Only placements that wait for Organize can be taken back.
    assert!(lib.item_unplace(&uid).is_err());
}

#[test]
fn incomplete_places_are_never_bulk_accepted() {
    archivist_core::home::isolate_for_tests();
    // The game and edition are known, the category is not: a place that stops early.
    let (_dir, mut lib) = library("ttrpg", &["D&D/5e/zzqx.pdf"]);
    scan(&mut lib);
    analyze(&mut lib);
    let s = suggestion(&lib, "D&D/5e/zzqx.pdf");
    assert_eq!(path_names(&s), "D&D/5e");
    assert_eq!(s.missing.as_deref(), Some("category"));
    assert!(!s.confident());
    // Even "accept everything" leaves it: it needs a category first. Accepting it on
    // its own (the user's explicit choice) still works.
    assert_eq!(lib.catalog_mut().accept_all(0.0).unwrap(), 0);
    lib.catalog_mut().suggestion_accept(&s.uid).unwrap();
}
