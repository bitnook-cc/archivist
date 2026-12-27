//! End-to-end filing tests on real temporary folders: plan → apply → undo, collisions,
//! crash injection with resume and rollback, catalog-only mode.

use super::*;
use crate::{library::FilingMode, plan::PlanScope, ItemFilter, Library, NoProgress};
use serde_json::json;
use std::{collections::BTreeSet, fs, path::Path};
use tempfile::TempDir;

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn library(kind: &str, files: &[(&str, &[u8])]) -> (TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    for (rel, content) in files {
        write(dir.path(), rel, content);
    }
    let mut library = Library::create(dir.path(), "Test", kind).unwrap();
    scan(&mut library);
    (dir, library)
}

fn scan(library: &mut Library) {
    let report = library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

fn uid_at(library: &Library, path: &str) -> String {
    library
        .catalog()
        .location_get(path)
        .unwrap()
        .unwrap_or_else(|| panic!("no location {path}"))
        .item_uid
        .unwrap()
}

/// Assign the item at `path` to `names` with `fields`.
fn assign(library: &mut Library, path: &str, names: &[&str], fields: serde_json::Value) -> String {
    let uid = uid_at(library, path);
    let serde_json::Value::Object(fields) = fields else {
        panic!("fields must be an object")
    };
    library.item_assign_path(&uid, names, fields).unwrap();
    uid
}

fn status(library: &Library, uid: &str) -> String {
    library
        .catalog()
        .item_get(uid)
        .unwrap()
        .unwrap()
        .item
        .status
}

fn apply(library: &mut Library) -> FilingReport {
    let plan = library.plan(&PlanScope::All).unwrap();
    library
        .apply(&plan, &NoProgress, &AtomicBool::new(false))
        .unwrap()
}

/// Files on disk (relative, `/`-separated), without `.archivist/` and dotfiles.
fn disk_files(root: &Path) -> BTreeSet<String> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.'))
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| {
            e.path()
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect()
}

/// The catalog's present locations match the disk exactly.
fn assert_consistent(library: &Library) {
    let present: BTreeSet<String> = library
        .catalog()
        .conn()
        .prepare("SELECT path FROM locations WHERE state = 'present'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(present, disk_files(library.root()));
}

fn set_filing(library: &mut Library, mode: FilingMode) {
    let mut config = library.config().clone();
    config.filing.mode = mode;
    library.save_config(config).unwrap();
}

#[test]
fn apply_then_undo_round_trips() {
    let (dir, mut lib) = library(
        "comics",
        &[
            ("Downloads/saga_1.cbz", b"saga one"),
            ("Downloads/saga_2.cbz", b"saga two"),
            ("Downloads/.DS_Store", b"junk"),
            ("Keep/unrelated.pdf", b"unrelated"),
        ],
    );
    let a = assign(
        &mut lib,
        "Downloads/saga_1.cbz",
        &["Image", "Saga"],
        json!({"volume": 1}),
    );
    let b = assign(
        &mut lib,
        "Downloads/saga_2.cbz",
        &["Image", "Saga"],
        json!({"volume": 2}),
    );
    let plan = lib.plan(&PlanScope::All).unwrap();
    assert_eq!(plan.moves.len(), 2);
    assert_eq!(plan.moves[0].to, "Image/Saga/Saga v01.cbz");
    assert_eq!(plan.new_folders, ["Image", "Image/Saga"]);
    assert_eq!(plan.summary(), "Move 2 files into 1 folder");
    // Deterministic apart from the id.
    let again = lib.plan(&PlanScope::All).unwrap();
    assert_eq!(again.moves, plan.moves);

    let report = lib
        .apply(&plan, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!((report.moved, report.items_filed), (2, 2));
    assert!(report.failed.is_empty());
    assert_eq!(report.folders_removed, ["Downloads"]);
    assert!(!dir.path().join("Downloads").exists());
    assert_eq!(status(&lib, &a), "filed");
    assert_consistent(&lib);
    // Search follows the new paths.
    let found = lib
        .catalog()
        .items_query(
            &ItemFilter {
                text: Some("Image Saga".into()),
                ..ItemFilter::default()
            },
            None,
            10,
        )
        .unwrap();
    assert_eq!(found.items.len(), 2);

    let history = lib.history_list().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].summary, "Moved 2 files into 1 folder");
    assert_eq!(history[0].moved, 2);

    // Replanning finds everything in place.
    let replan = lib.plan(&PlanScope::All).unwrap();
    assert!(replan.moves.is_empty());
    assert_eq!(replan.unchanged.len(), 2);

    let id = lib.last_undoable().unwrap().unwrap();
    let undo = lib.undo(&id, &NoProgress, &AtomicBool::new(false)).unwrap();
    assert_eq!((undo.restored, undo.items_restored), (2, 2));
    assert_eq!(undo.state, Some(JournalState::Undone));
    assert!(dir.path().join("Downloads/saga_2.cbz").is_file());
    assert!(!dir.path().join("Image").exists());
    assert_eq!(status(&lib, &b), "accepted");
    assert_consistent(&lib);
    let history = lib.history_list().unwrap();
    assert!(history[0].undone);
    assert!(lib.last_undoable().unwrap().is_none());
}

#[test]
fn collisions_block_only_their_items() {
    let (dir, mut lib) = library(
        "comics",
        &[
            ("a/one.cbz", b"one"),
            ("b/one again.cbz", b"one, other scan"),
            ("c/two.cbz", b"two"),
            ("d/three.cbz", b"three"),
            ("Image/Saga/Saga v03.cbz.txt", b"not a comic"),
        ],
    );
    let x = assign(
        &mut lib,
        "a/one.cbz",
        &["Image", "Saga"],
        json!({"volume": 1}),
    );
    let y = assign(
        &mut lib,
        "b/one again.cbz",
        &["Image", "Saga"],
        json!({"volume": "01"}),
    );
    let z = assign(
        &mut lib,
        "c/two.cbz",
        &["Image", "Saga"],
        json!({"volume": 2}),
    );
    // A file the catalog does not know sits at the target (case differs).
    write(dir.path(), "image/saga/SAGA V03.cbz", b"stranger");
    let w = assign(
        &mut lib,
        "d/three.cbz",
        &["Image", "Saga"],
        json!({"volume": 3}),
    );

    let plan = lib.plan(&PlanScope::All).unwrap();
    let blocked: BTreeSet<&str> = plan
        .items
        .iter()
        .filter(|i| i.blocked)
        .map(|i| i.uid.as_str())
        .collect();
    assert_eq!(
        blocked,
        BTreeSet::from([x.as_str(), y.as_str(), w.as_str()])
    );
    assert_eq!(plan.collisions.len(), 2, "{:?}", plan.collisions);
    assert_eq!(plan.moves.len(), 1);
    assert_eq!(plan.moves[0].item_uid, z);

    apply(&mut lib);
    assert_eq!(status(&lib, &z), "filed");
    assert_eq!(status(&lib, &x), "accepted");
    assert_eq!(
        fs::read(dir.path().join("image/saga/SAGA V03.cbz")).unwrap(),
        b"stranger"
    );
}

#[test]
fn chains_and_case_only_renames() {
    let (dir, mut lib) = library(
        "comics",
        &[
            ("Image/Saga/saga v01.cbz", b"one"),
            ("Image/Saga/Saga v02.cbz", b"two"),
        ],
    );
    // v01 only changes case; v02's file becomes v03, and v01's... stays v01.
    assign(
        &mut lib,
        "Image/Saga/saga v01.cbz",
        &["Image", "Saga"],
        json!({"volume": 1}),
    );
    let b = assign(
        &mut lib,
        "Image/Saga/Saga v02.cbz",
        &["Image", "Saga"],
        json!({"volume": 3}),
    );
    let plan = lib.plan(&PlanScope::All).unwrap();
    assert!(plan.collisions.is_empty(), "{:?}", plan.collisions);
    assert_eq!(plan.moves.len(), 2);
    let report = apply(&mut lib);
    assert_eq!(report.moved, 2, "{report:?}");
    let names: Vec<String> = fs::read_dir(dir.path().join("Image/Saga"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.'))
        .collect();
    let names: BTreeSet<String> = names.into_iter().collect();
    assert_eq!(
        names,
        BTreeSet::from(["Saga v01.cbz".into(), "Saga v03.cbz".into()])
    );
    assert_consistent(&lib);

    // A swap needs a temporary name: v01 ↔ v03.
    let a = uid_at(&lib, "Image/Saga/Saga v01.cbz");
    lib.item_assign_path(
        &a,
        &["Image", "Saga"],
        json!({"volume": 3}).as_object().unwrap().clone(),
    )
    .unwrap();
    lib.item_assign_path(
        &b,
        &["Image", "Saga"],
        json!({"volume": 1}).as_object().unwrap().clone(),
    )
    .unwrap();
    let plan = lib.plan(&PlanScope::All).unwrap();
    assert!(plan.collisions.is_empty(), "{:?}", plan.collisions);
    apply(&mut lib);
    assert_eq!(
        fs::read(dir.path().join("Image/Saga/Saga v01.cbz")).unwrap(),
        b"two"
    );
    assert_eq!(
        fs::read(dir.path().join("Image/Saga/Saga v03.cbz")).unwrap(),
        b"one"
    );
    assert_consistent(&lib);
    let id = lib.last_undoable().unwrap().unwrap();
    lib.undo(&id, &NoProgress, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        fs::read(dir.path().join("Image/Saga/Saga v01.cbz")).unwrap(),
        b"one"
    );
    assert_consistent(&lib);
}

#[test]
fn reserved_names_and_missing_levels() {
    let (dir, mut lib) = library(
        "comics",
        &[
            ("x/con.cbz", b"con"),
            ("y/loose.cbz", b"loose"),
            ("z/what.cbz", b"q"),
        ],
    );
    assign(&mut lib, "x/con.cbz", &["Aux", "CON"], json!({"volume": 1}));
    // No series: the fallback template applies.
    let loose = assign(&mut lib, "y/loose.cbz", &["Image"], json!({}));
    assign(
        &mut lib,
        "z/what.cbz",
        &["Image", "What?: Now"],
        json!({"volume": 2}),
    );
    let plan = lib.plan(&PlanScope::All).unwrap();
    let targets: BTreeSet<&str> = plan.moves.iter().map(|m| m.to.as_str()).collect();
    assert_eq!(
        targets,
        BTreeSet::from([
            "Aux_/CON_/CON v01.cbz",
            "Image/What_ - Now/What_ - Now v02.cbz",
            "_Unsorted/y/loose.cbz"
        ])
    );
    assert!(plan.items.iter().any(|i| i.uid == loose && i.fallback));
    apply(&mut lib);
    assert!(dir.path().join("Aux_/CON_/CON v01.cbz").is_file());
    // Already in the fallback folder: not nested again.
    let replan = lib.plan(&PlanScope::All).unwrap();
    assert!(replan.moves.is_empty(), "{:?}", replan.moves);
}

#[test]
fn placed_items_missing_a_field_keep_their_name_in_their_place() {
    let (dir, mut lib) = library(
        "comics",
        &[(
            "Nigel Findley/Shadowrun Legends_ 2XS (37)/2XS.epub",
            b"novel",
        )],
    );
    let uid = assign(
        &mut lib,
        "Nigel Findley/Shadowrun Legends_ 2XS (37)/2XS.epub",
        &["Catalyst Game Labs", "Shadowrun Legends"],
        json!({}),
    );
    let plan = lib.plan(&PlanScope::All).unwrap();
    let targets: Vec<&str> = plan.moves.iter().map(|m| m.to.as_str()).collect();
    assert_eq!(targets, ["Catalyst Game Labs/Shadowrun Legends/2XS.epub"]);
    let item = plan.items.iter().find(|i| i.uid == uid).unwrap();
    assert!(!item.fallback);
    apply(&mut lib);
    assert!(dir
        .path()
        .join("Catalyst Game Labs/Shadowrun Legends/2XS.epub")
        .is_file());
    assert!(lib.plan(&PlanScope::All).unwrap().moves.is_empty());
}

#[test]
fn ttrpg_products_keep_their_structure() {
    let (dir, mut lib) = library(
        "ttrpg",
        &[
            ("Downloads/Curse/Curse of Strahd.pdf", b"main pdf"),
            ("Downloads/Curse/Maps/Castle.png", b"map"),
            ("Downloads/Curse/Maps/Village.png", b"map 2"),
            ("Downloads/Mork Borg.pdf", b"mork"),
        ],
    );
    let main = uid_at(&lib, "Downloads/Curse/Curse of Strahd.pdf");
    let others = [
        uid_at(&lib, "Downloads/Curse/Maps/Castle.png"),
        uid_at(&lib, "Downloads/Curse/Maps/Village.png"),
    ];
    let other_refs: Vec<&str> = others.iter().map(String::as_str).collect();
    lib.catalog_mut().item_join(&main, &other_refs).unwrap();
    lib.item_assign_path(
        &main,
        &["D&D", "5e", "Adventures", "Curse of Strahd"],
        serde_json::Map::new(),
    )
    .unwrap();
    // No edition: the optional level is skipped.
    lib.item_assign_path(
        &uid_at(&lib, "Downloads/Mork Borg.pdf"),
        &["Mörk Borg", "Core Rules", "Mörk Borg"],
        serde_json::Map::new(),
    )
    .unwrap();
    let report = apply(&mut lib);
    assert!(report.failed.is_empty(), "{report:?}");
    let product = dir.path().join("D&D/5e/Adventures/Curse of Strahd");
    assert!(product.join("Curse of Strahd.pdf").is_file());
    assert!(product.join("Maps/Castle.png").is_file());
    assert!(product.join("Maps/Village.png").is_file());
    assert!(dir
        .path()
        .join("Mörk Borg/Core Rules/Mörk Borg/Mork Borg.pdf")
        .is_file());
    assert!(!dir.path().join("Downloads").exists());
    assert_consistent(&lib);
    assert!(lib.plan(&PlanScope::All).unwrap().moves.is_empty());
}

#[test]
fn duplicates_stay_in_place() {
    let (dir, mut lib) = library(
        "comics",
        &[("a/saga.cbz", b"same"), ("b/saga copy.cbz", b"same")],
    );
    let uid = assign(
        &mut lib,
        "a/saga.cbz",
        &["Image", "Saga"],
        json!({"volume": 1}),
    );
    let plan = lib.plan(&PlanScope::Items(vec![uid])).unwrap();
    assert_eq!(plan.moves.len(), 1);
    assert_eq!(plan.duplicates.len(), 1);
    assert_eq!(plan.duplicates[0].path, "b/saga copy.cbz");
    lib.apply(&plan, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(dir.path().join("b/saga copy.cbz").is_file());
    assert!(dir.path().join("Image/Saga/Saga v01.cbz").is_file());
    assert_consistent(&lib);
}

#[test]
fn partial_failures_and_undo() {
    let (dir, mut lib) = library(
        "comics",
        &[
            ("in/1.cbz", b"one"),
            ("in/2.cbz", b"two"),
            ("in/3.cbz", b"three"),
        ],
    );
    let uids: Vec<String> = (1..=3)
        .map(|n| {
            assign(
                &mut lib,
                &format!("in/{n}.cbz"),
                &["Image", "Saga"],
                json!({"volume": n}),
            )
        })
        .collect();
    let plan = lib.plan(&PlanScope::All).unwrap();
    // The file changes after planning: its move must fail, the others go ahead.
    fs::write(dir.path().join("in/2.cbz"), b"two, edited elsewhere").unwrap();
    let report = lib
        .apply(&plan, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(report.moved, 2);
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert!(report.failed[0].1.contains("changed"), "{report:?}");
    assert_eq!(status(&lib, &uids[1]), "accepted");
    assert_eq!(status(&lib, &uids[0]), "filed");
    assert!(dir.path().join("in/2.cbz").is_file());

    // Something now occupies an original path: that file cannot go back.
    write(dir.path(), "in/3.cbz", b"newcomer");
    let undo = lib
        .undo(&plan.id, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(undo.restored, 1);
    assert_eq!(undo.failed.len(), 1);
    assert_eq!(undo.state, Some(JournalState::Complete));
    assert_eq!(status(&lib, &uids[0]), "accepted");
    assert_eq!(status(&lib, &uids[2]), "filed");
    assert_eq!(fs::read(dir.path().join("in/3.cbz")).unwrap(), b"newcomer");
    // Retry once the path is free.
    fs::remove_file(dir.path().join("in/3.cbz")).unwrap();
    let undo = lib
        .undo(&plan.id, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(undo.restored, 1);
    assert_eq!(undo.state, Some(JournalState::Undone));
    assert_eq!(fs::read(dir.path().join("in/3.cbz")).unwrap(), b"three");
}

/// Crash after `n` moves; returns the plan id.
fn crash_during_apply(lib: &mut Library, n: usize) -> String {
    let plan = lib.plan(&PlanScope::All).unwrap();
    CRASH_AFTER.with(|c| c.set(Some(n)));
    let err = lib
        .apply(&plan, &NoProgress, &AtomicBool::new(false))
        .unwrap_err();
    assert!(err.to_string().contains("simulated crash"));
    plan.id
}

fn crash_fixture() -> (TempDir, Library) {
    let files: Vec<(String, Vec<u8>)> = (1..=5)
        .map(|n| (format!("in/{n}.cbz"), format!("content {n}").into_bytes()))
        .collect();
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_slice()))
        .collect();
    let (dir, mut lib) = library("comics", &refs);
    for n in 1..=5 {
        assign(
            &mut lib,
            &format!("in/{n}.cbz"),
            &["Image", "Saga"],
            json!({"volume": n}),
        );
    }
    (dir, lib)
}

#[test]
fn crash_then_resume_completes() {
    let (dir, mut lib) = crash_fixture();
    let id = crash_during_apply(&mut lib, 2);
    drop(lib);
    let mut lib = Library::open(dir.path()).unwrap();
    let pending = lib.pending_journals().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, id);
    assert!(lib.plan(&PlanScope::All).is_ok());
    assert!(lib
        .apply(
            &lib.plan(&PlanScope::All).unwrap(),
            &NoProgress,
            &AtomicBool::new(false)
        )
        .is_err());
    let report = lib
        .journal_resume(&id, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(report.failed.is_empty(), "{report:?}");
    assert_eq!(report.items_filed, 5);
    assert_eq!(report.state, Some(JournalState::Complete));
    for n in 1..=5 {
        assert!(dir
            .path()
            .join(format!("Image/Saga/Saga v0{n}.cbz"))
            .is_file());
    }
    assert!(lib.pending_journals().unwrap().is_empty());
    assert_consistent(&lib);
    // A rescan sees nothing new.
    let rescan = lib.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert_eq!((rescan.added, rescan.removed, rescan.renamed), (0, 0, 0));
}

#[test]
fn crash_then_rollback_restores() {
    let (dir, mut lib) = crash_fixture();
    let id = crash_during_apply(&mut lib, 3);
    drop(lib);
    let mut lib = Library::open(dir.path()).unwrap();
    let report = lib
        .journal_rollback(&id, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(report.failed.is_empty(), "{report:?}");
    assert_eq!(report.restored, 4);
    assert_eq!(report.state, Some(JournalState::Undone));
    for n in 1..=5 {
        assert!(dir.path().join(format!("in/{n}.cbz")).is_file());
    }
    assert!(!dir.path().join("Image").exists());
    assert_consistent(&lib);
    let uid = uid_at(&lib, "in/1.cbz");
    assert_eq!(status(&lib, &uid), "accepted");
}

#[test]
fn crash_during_undo_then_resume_and_rollback() {
    let (dir, mut lib) = crash_fixture();
    let plan = lib.plan(&PlanScope::All).unwrap();
    lib.apply(&plan, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    CRASH_AFTER.with(|c| c.set(Some(1)));
    assert!(lib
        .undo(&plan.id, &NoProgress, &AtomicBool::new(false))
        .is_err());
    drop(lib);
    let mut lib = Library::open(dir.path()).unwrap();
    assert_eq!(lib.pending_journals().unwrap().len(), 1);
    // Rolling back an interrupted undo re-applies the plan.
    let report = lib
        .journal_rollback(&plan.id, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(report.failed.is_empty(), "{report:?}");
    assert_eq!(report.state, Some(JournalState::Complete));
    assert!(dir.path().join("Image/Saga/Saga v05.cbz").is_file());
    assert_consistent(&lib);

    CRASH_AFTER.with(|c| c.set(Some(2)));
    assert!(lib
        .undo(&plan.id, &NoProgress, &AtomicBool::new(false))
        .is_err());
    drop(lib);
    let mut lib = Library::open(dir.path()).unwrap();
    let report = lib
        .journal_resume(&plan.id, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(report.state, Some(JournalState::Undone));
    assert!(dir.path().join("in/5.cbz").is_file());
    assert_consistent(&lib);
}

#[test]
fn cancel_leaves_a_resumable_journal() {
    let (dir, mut lib) = crash_fixture();
    let plan = lib.plan(&PlanScope::All).unwrap();
    let cancel = AtomicBool::new(false);
    let progress = |p: FilingProgress| {
        if p.done == 2 {
            cancel.store(true, Ordering::Relaxed);
        }
    };
    let report = lib.apply(&plan, &progress, &cancel).unwrap();
    assert!(report.cancelled);
    assert_eq!(report.moved, 3);
    assert_eq!(report.state, Some(JournalState::Applying));
    assert_consistent(&lib);
    drop(lib);
    let mut lib = Library::open(dir.path()).unwrap();
    let report = lib
        .journal_resume(&plan.id, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(report.moved, 2);
    assert_eq!(report.items_filed, 5);
    assert_consistent(&lib);
}

#[test]
fn catalog_only_mode_never_moves_files() {
    let (dir, mut lib) = library("comics", &[("in/a.cbz", b"a")]);
    set_filing(&mut lib, FilingMode::CatalogOnly);
    let uid = assign(
        &mut lib,
        "in/a.cbz",
        &["Image", "Saga"],
        json!({"volume": 1}),
    );
    let plan = lib.plan(&PlanScope::All).unwrap();
    assert_eq!(plan.moves.len(), 1, "the virtual view still renders");
    assert_eq!(plan.summary(), "File 1 item (catalog only)");
    let report = lib
        .apply(&plan, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!((report.moved, report.items_filed), (0, 1));
    assert!(dir.path().join("in/a.cbz").is_file());
    assert_eq!(status(&lib, &uid), "filed");
    assert_eq!(
        lib.history_list().unwrap()[0].summary,
        "Filed 1 item (catalog only)"
    );
    lib.undo(&plan.id, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(status(&lib, &uid), "accepted");
}

#[test]
fn filing_writes_no_sidecars() {
    // Review C16: everything stays in the catalog; no `.archivist.json` anywhere.
    let (dir, mut lib) = library("comics", &[("in/a.cbz", b"aaa"), ("in/b.cbz", b"bbb")]);
    assign(
        &mut lib,
        "in/a.cbz",
        &["Image", "Saga"],
        json!({"volume": 1}),
    );
    assign(
        &mut lib,
        "in/b.cbz",
        &["Image", "Saga"],
        json!({"volume": 2}),
    );
    apply(&mut lib);
    let mut stack = vec![dir.path().to_owned()];
    while let Some(folder) = stack.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let entry = entry.unwrap();
            assert_ne!(entry.file_name(), ".archivist.json", "{:?}", entry.path());
            if entry.file_type().unwrap().is_dir() {
                stack.push(entry.path());
            }
        }
    }
}

#[test]
fn nfd_names_are_moved_by_their_disk_spelling() {
    // "Mörk" decomposed (o + combining diaeresis), as copied from a Mac.
    let nfd = "in/Mo\u{308}rk.cbz";
    let (dir, mut lib) = library("comics", &[(nfd, b"nfd")]);
    let loc = lib.catalog().location_get("in/Mörk.cbz").unwrap().unwrap();
    assert_eq!(loc.path, "in/Mörk.cbz");
    let uid = loc.item_uid.unwrap();
    lib.item_assign_path(
        &uid,
        &["Image", "Saga"],
        json!({"volume": 1}).as_object().unwrap().clone(),
    )
    .unwrap();
    let report = apply(&mut lib);
    assert!(report.failed.is_empty(), "{report:?}");
    assert!(dir.path().join("Image/Saga/Saga v01.cbz").is_file());
    lib.undo(
        &lib.last_undoable().unwrap().unwrap(),
        &NoProgress,
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(dir.path().join(nfd).is_file());
}

/// Names in `dir` (dotfiles included).
fn names_in(root: &Path, dir: &str) -> BTreeSet<String> {
    fs::read_dir(root.join(dir))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn a_failed_undo_never_leaves_a_file_at_a_temporary_name() {
    // The reviewer's probe: a swap (v01 ↔ v03) goes through a temporary name; the
    // user edits a file after applying; the undo cannot finish.
    let (dir, mut lib) = library(
        "comics",
        &[
            ("Image/Saga/Saga v01.cbz", b"one"),
            ("Image/Saga/Saga v03.cbz", b"two"),
        ],
    );
    assign(
        &mut lib,
        "Image/Saga/Saga v01.cbz",
        &["Image", "Saga"],
        json!({"volume": 3}),
    );
    assign(
        &mut lib,
        "Image/Saga/Saga v03.cbz",
        &["Image", "Saga"],
        json!({"volume": 1}),
    );
    let plan = lib.plan(&PlanScope::All).unwrap();
    let report = lib
        .apply(&plan, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(report.failed.is_empty(), "{report:?}");
    fs::write(dir.path().join("Image/Saga/Saga v03.cbz"), b"one-edited").unwrap();

    let report = lib
        .undo(&plan.id, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(!report.failed.is_empty(), "{report:?}");
    assert_eq!(
        names_in(dir.path(), "Image/Saga"),
        BTreeSet::from(["Saga v01.cbz".into(), "Saga v03.cbz".into()]),
        "nothing parked"
    );
    // The plan is still applied where it could not be undone: undo can be retried.
    assert_eq!(report.state, Some(JournalState::Complete));
    assert_eq!(
        fs::read(dir.path().join("Image/Saga/Saga v01.cbz")).unwrap(),
        b"two"
    );
    assert!(lib.pending_journals().unwrap().is_empty());
    let scan = lib.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert!(scan.parked.is_empty());
    for name in ["Saga v01.cbz", "Saga v03.cbz"] {
        assert!(lib
            .catalog()
            .location_get(&format!("Image/Saga/{name}"))
            .unwrap()
            .is_some());
    }
}

#[test]
fn a_parked_file_that_cannot_leave_keeps_the_journal_pending() {
    let (dir, mut lib) = library(
        "comics",
        &[
            ("Image/Saga/Saga v01.cbz", b"one"),
            ("Image/Saga/Saga v03.cbz", b"two"),
        ],
    );
    assign(
        &mut lib,
        "Image/Saga/Saga v01.cbz",
        &["Image", "Saga"],
        json!({"volume": 3}),
    );
    assign(
        &mut lib,
        "Image/Saga/Saga v03.cbz",
        &["Image", "Saga"],
        json!({"volume": 1}),
    );
    let plan = lib.plan(&PlanScope::All).unwrap();
    // Park, then stop before the file moves on, as if the run died there.
    CRASH_AFTER.with(|c| c.set(Some(1)));
    assert!(lib
        .apply(&plan, &NoProgress, &AtomicBool::new(false))
        .is_err());
    // Both ways out are taken by other files now.
    let parked: Vec<String> = names_in(dir.path(), "Image/Saga")
        .into_iter()
        .filter(|n| is_temp_name(n))
        .collect();
    assert_eq!(parked.len(), 1, "one file parked");
    let saga = dir.path().join("Image/Saga");
    for name in ["Saga v01.cbz", "Saga v03.cbz"] {
        if !saga.join(name).exists() {
            fs::write(saga.join(name), b"someone else").unwrap();
        }
    }
    let report = lib
        .journal_resume(&plan.id, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(report.state, Some(JournalState::Applying), "{report:?}");
    assert!(report
        .failed
        .iter()
        .any(|(p, m)| is_temp_name(p) && m.contains("temporary")));
    // Scans refuse while the journal is pending, and report the parked file otherwise.
    assert!(matches!(
        lib.scan(&NoProgress, &AtomicBool::new(false)),
        Err(Error::OrganizePending { .. })
    ));
    let walked = crate::scan::walk::walk(
        &crate::folders::Roots::single(dir.path()),
        &crate::scan::walk::Filter::new(&lib.config().scan).unwrap(),
        &NoProgress,
        &AtomicBool::new(false),
    );
    assert_eq!(walked.parked, [format!("Image/Saga/{}", parked[0])]);
}

#[test]
fn stray_temporary_files_are_reported_by_scans() {
    let (dir, mut lib) = library("comics", &[("a.cbz", b"a")]);
    write(dir.path(), "x/.archivist-abc-1.tmp", b"parked");
    let report = lib.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert_eq!(report.parked, ["x/.archivist-abc-1.tmp"]);
    assert!(lib
        .catalog()
        .location_get("x/.archivist-abc-1.tmp")
        .unwrap()
        .is_none());
}

#[test]
fn cancel_never_stops_while_a_file_is_parked() {
    // The reviewer's probe: two case-only renames, cancel after the first step.
    let (dir, mut lib) = library(
        "comics",
        &[
            ("Image/Saga/saga v01.cbz", b"one"),
            ("Image/Saga/saga v02.cbz", b"two"),
        ],
    );
    for (path, v) in [
        ("Image/Saga/saga v01.cbz", 1),
        ("Image/Saga/saga v02.cbz", 2),
    ] {
        assign(&mut lib, path, &["Image", "Saga"], json!({"volume": v}));
    }
    let plan = lib.plan(&PlanScope::All).unwrap();
    let steps = order_steps(&plan.id, &plan.moves);
    // Each park is followed by its unpark.
    for pair in steps.chunks(2) {
        assert!(is_temp_name(&pair[0].mv.to) && pair[1].mv.from == pair[0].mv.to);
    }
    for stop_at in 1..=3 {
        let (dir, lib) = (&dir, &mut lib);
        let plan = lib.plan(&PlanScope::All).unwrap();
        if plan.moves.is_empty() {
            break;
        }
        let cancel = AtomicBool::new(false);
        let progress = |p: FilingProgress| {
            if p.done == stop_at {
                cancel.store(true, Ordering::Relaxed);
            }
        };
        let report = lib.apply(&plan, &progress, &cancel).unwrap();
        assert!(
            !names_in(dir.path(), "Image/Saga")
                .iter()
                .any(|n| is_temp_name(n)),
            "cancelled with a file parked: {report:?}"
        );
        if report.cancelled {
            let resumed = lib
                .journal_resume(&plan.id, &NoProgress, &AtomicBool::new(false))
                .unwrap();
            assert_eq!(resumed.state, Some(JournalState::Complete), "{resumed:?}");
        }
    }
    assert_eq!(
        names_in(dir.path(), "Image/Saga"),
        BTreeSet::from(["Saga v01.cbz".into(), "Saga v02.cbz".into()])
    );
    assert_consistent(&lib);
}

#[test]
fn a_pending_journal_blocks_scans_assignments_and_other_undos() {
    let (dir, mut lib) = crash_fixture();
    // One plan applied completely (undoable) ...
    write(dir.path(), "in/6.cbz", b"content 6");
    scan(&mut lib);
    assign(
        &mut lib,
        "in/6.cbz",
        &["Image", "Other"],
        json!({"volume": 1}),
    );
    let first = lib
        .plan(&PlanScope::Items(vec![uid_at(&lib, "in/6.cbz")]))
        .unwrap();
    lib.apply(&first, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    // ... and one interrupted.
    let id = crash_during_apply(&mut lib, 2);
    let pending =
        |r: Result<()>| matches!(r, Err(Error::OrganizePending { id: ref p }) if *p == id);
    assert!(pending(
        lib.scan(&NoProgress, &AtomicBool::new(false)).map(|_| ())
    ));
    assert!(pending(
        lib.scan_confirm_missing(&NoProgress, &AtomicBool::new(false))
            .map(|_| ())
    ));
    let uid = uid_at(&lib, "in/5.cbz");
    assert!(pending(
        lib.item_assign_path(&uid, &["Image", "X"], serde_json::Map::new())
            .map(|_| ())
    ));
    assert!(pending(
        lib.undo(&first.id, &NoProgress, &AtomicBool::new(false))
            .map(|_| ())
    ));
    assert!(pending(
        lib.apply(&first, &NoProgress, &AtomicBool::new(false))
            .map(|_| ())
    ));
    // After a rollback everything works again (also after reopening).
    lib.journal_rollback(&id, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    scan(&mut lib);
    let report = lib
        .undo(&first.id, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(report.state, Some(JournalState::Undone));
    assert_consistent(&lib);
}

#[test]
fn targets_use_the_spelling_of_existing_folders() {
    let (dir, mut lib) = library(
        "comics",
        &[
            ("image/saga/notes.pdf", b"notes"),
            ("in/1.cbz", b"one"),
            ("in/2.cbz", b"two"),
        ],
    );
    assign(
        &mut lib,
        "in/1.cbz",
        &["Image", "Saga"],
        json!({"volume": 1}),
    );
    assign(
        &mut lib,
        "in/2.cbz",
        &["Image", "New"],
        json!({"volume": 2}),
    );
    let plan = lib.plan(&PlanScope::All).unwrap();
    let targets: BTreeSet<&str> = plan.moves.iter().map(|m| m.to.as_str()).collect();
    assert_eq!(
        targets,
        BTreeSet::from(["image/saga/Saga v01.cbz", "image/New/New v02.cbz"]),
        "existing folders keep their spelling, new ones under them follow the template"
    );
    let report = lib
        .apply(&plan, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(report.failed.is_empty(), "{report:?}");
    assert!(lib
        .catalog()
        .location_get("image/saga/Saga v01.cbz")
        .unwrap()
        .is_some());
    assert_consistent(&lib);
    // Planning again settles: nothing to move.
    scan(&mut lib);
    let again = lib.plan(&PlanScope::All).unwrap();
    assert!(again.moves.is_empty(), "{:?}", again.moves);
    assert!(dir.path().join("image/saga/Saga v01.cbz").is_file());
}

/// Regression tests for the second review (O1–O10).
#[path = "tests_review2.rs"]
mod review2;
