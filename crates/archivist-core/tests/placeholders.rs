//! Online-only cloud files (design §4.1, "Placeholder items"): files that were never
//! read stand in the library as placeholder items, and become normal items when they
//! are downloaded.
//!
//! Placeholders are simulated with iCloud stub files (`.Name.pdf.icloud` stands for an
//! online-only `Name.pdf`), which the walker recognizes by name on every platform, so
//! the tests go through the same detection path as real cloud files.

use archivist_core::{
    catalog::ItemDetail, plan::CLOUD_REASON, ItemFilter, ItemList, Library, NoProgress, PlanScope,
    ScanReport, Suggestion, SuggestionFilter,
};
use serde_json::Map;
use std::{fs, path::Path, sync::atomic::AtomicBool};
use tempfile::TempDir;

const SAGA_1: &[u8] = b"%PDF-1.4 saga volume one";
const SAGA_2: &[u8] = b"%PDF-1.4 saga volume two";

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// The iCloud stub that stands for `rel` (`a/b.pdf` → `a/.b.pdf.icloud`).
fn stub_of(rel: &str) -> String {
    match rel.rsplit_once('/') {
        Some((dir, name)) => format!("{dir}/.{name}.icloud"),
        None => format!(".{rel}.icloud"),
    }
}

/// Make `rel` online-only (a stub in its place, the file gone).
fn dehydrate(root: &Path, rel: &str, keep_stat: bool) {
    let real = root.join(rel);
    let stub = root.join(stub_of(rel));
    let meta = fs::metadata(&real).unwrap();
    // A dehydrated file reports the size and mtime of its content.
    fs::write(&stub, vec![b'x'; meta.len() as usize]).unwrap();
    if keep_stat {
        let file = fs::OpenOptions::new().write(true).open(&stub).unwrap();
        file.set_modified(meta.modified().unwrap()).unwrap();
    }
    fs::remove_file(real).unwrap();
}

/// Download `rel`: the stub goes, the real file arrives with `content`.
fn hydrate(root: &Path, rel: &str, content: &[u8]) {
    fs::remove_file(root.join(stub_of(rel))).unwrap();
    write(root, rel, content);
}

fn library(files: &[(&str, &[u8])]) -> (TempDir, Library) {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    for (rel, content) in files {
        write(dir.path(), rel, content);
    }
    let library = Library::create(dir.path(), "Test", "comics").unwrap();
    (dir, library)
}

fn scan(library: &mut Library) -> ScanReport {
    let report = library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    report
}

fn scan_and_analyze(library: &mut Library) -> ScanReport {
    let report = scan(library);
    library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    report
}

/// The item that has (or stands for) `rel`.
fn item_at(library: &Library, rel: &str) -> ItemDetail {
    let loc = library.catalog().location_get(rel).unwrap().unwrap();
    let uid = loc.item_uid.expect("the path belongs to an item");
    library.catalog().item_get(&uid).unwrap().unwrap()
}

fn suggestion(library: &Library, uid: &str) -> Option<Suggestion> {
    library
        .catalog()
        .suggestions_list(&SuggestionFilter::default(), None, 100)
        .unwrap()
        .suggestions
        .into_iter()
        .find(|s| s.uid == uid)
}

fn names(s: &Suggestion) -> Vec<&str> {
    s.path.iter().map(|n| n.name.as_str()).collect()
}

fn count(library: &Library, list: ItemList) -> u64 {
    library
        .catalog()
        .items_count(&ItemFilter {
            list,
            ..ItemFilter::default()
        })
        .unwrap()
}

#[test]
fn never_read_placeholder_becomes_an_online_only_item() {
    let (dir, mut lib) = library(&[("Image/Saga/Saga v01.pdf", SAGA_1)]);
    write(dir.path(), "Image/Saga/.Saga v02.pdf.icloud", b"stub plist");
    let report = scan_and_analyze(&mut lib);
    assert_eq!((report.pending, report.online_only), (1, 1));
    assert_eq!(report.online_only_paths, ["Image/Saga/Saga v02.pdf"]);

    let stats = lib.catalog().stats().unwrap();
    assert_eq!(
        (stats.items, stats.blobs),
        (2, 1),
        "no blob without content"
    );
    assert_eq!(count(&lib, ItemList::All), 2, "All items counts it");

    let item = item_at(&lib, "Image/Saga/Saga v02.pdf");
    assert_eq!(item.item.title, "Saga v02");
    assert!(item.item.online_only);
    assert!(item.blobs.is_empty() && item.signals.is_empty());
    assert_eq!(item.placeholders.len(), 1);
    assert_eq!(item.placeholders[0].state, "pending");
    assert_eq!(item.placeholders[0].hash, None);
    assert_eq!(item.item.file_count, 1);
    // Search finds it by its path.
    let found = lib
        .catalog()
        .items_query(
            &ItemFilter {
                text: Some("saga v02".into()),
                ..ItemFilter::default()
            },
            None,
            10,
        )
        .unwrap();
    assert_eq!(found.items.len(), 1);

    // Folder and file name still say where it belongs.
    let s = suggestion(&lib, &item.item.uid).expect("a suggestion from its path");
    assert_eq!(names(&s), ["Image", "Saga"], "{:#?}", s.reasons);
    assert!(s.reasons.iter().all(|r| r.source != "pdfinfo"));
    let normal = item_at(&lib, "Image/Saga/Saga v01.pdf");
    assert!(!normal.item.online_only);

    // Scanning again changes nothing.
    let again = scan(&mut lib);
    assert_eq!((again.online_only, again.added), (1, 0));
    assert_eq!(lib.catalog().stats().unwrap().items, 2);
}

#[test]
fn downloaded_placeholder_keeps_its_item_and_decisions() {
    let (dir, mut lib) = library(&[("Image/Saga/Saga v01.pdf", SAGA_1)]);
    write(dir.path(), "Downloads/.saga_2.pdf.icloud", b"stub");
    scan_and_analyze(&mut lib);
    let before = item_at(&lib, "Downloads/saga_2.pdf");
    let uid = before.item.uid.clone();
    // Reviewed by name while online-only.
    let leaf = lib
        .item_assign_path(&uid, &["Image", "Saga"], Map::new())
        .unwrap();

    hydrate(dir.path(), "Downloads/saga_2.pdf", SAGA_2);
    let report = scan_and_analyze(&mut lib);
    assert_eq!(
        (report.hydrated, report.online_only, report.added),
        (1, 0, 0)
    );

    let after = item_at(&lib, "Downloads/saga_2.pdf");
    assert_eq!(after.item.uid, uid, "same item");
    assert!(!after.item.online_only && after.placeholders.is_empty());
    assert_eq!(after.blobs.len(), 1);
    assert_eq!(
        after.item.path.iter().map(|n| n.id).collect::<Vec<_>>(),
        leaf
    );
    assert_eq!(after.item.status, "accepted");
    // The choice moved onto the content as a user signal; content is extracted now.
    assert!(after
        .signals
        .iter()
        .any(|s| s.source == "user" && s.value == "Saga"));
    assert!(after.signals.iter().any(|s| s.source == "filename"));
    assert_eq!(lib.catalog().stats().unwrap().items, 2);
}

#[test]
fn rejected_suggestion_of_a_placeholder_stays_rejected() {
    let (dir, mut lib) = library(&[("Image/Saga/Saga v01.pdf", SAGA_1)]);
    write(dir.path(), "Image/Saga/.Saga v02.pdf.icloud", b"stub");
    scan_and_analyze(&mut lib);
    let uid = item_at(&lib, "Image/Saga/Saga v02.pdf").item.uid;
    assert!(suggestion(&lib, &uid).is_some());
    lib.catalog_mut().suggestion_reject(&uid).unwrap();
    lib.analyze(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert!(
        suggestion(&lib, &uid).is_none_or(|s| names(&s) != ["Image", "Saga"]),
        "the rejected place is not suggested again"
    );
}

#[test]
fn placeholder_whose_content_is_known_merges_into_that_item() {
    let (dir, mut lib) = library(&[("Image/Saga/Saga v01.pdf", SAGA_1)]);
    write(dir.path(), "Backup/.copy of saga.pdf.icloud", b"stub");
    scan_and_analyze(&mut lib);
    let existing = item_at(&lib, "Image/Saga/Saga v01.pdf").item.uid;
    let placeholder = item_at(&lib, "Backup/copy of saga.pdf").item.uid;
    assert_ne!(existing, placeholder);
    // The user placed the placeholder; the existing item is still undecided.
    let leaf = lib
        .item_assign_path(&placeholder, &["Image", "Saga"], Map::new())
        .unwrap();

    hydrate(dir.path(), "Backup/copy of saga.pdf", SAGA_1);
    let report = scan_and_analyze(&mut lib);
    assert_eq!((report.hydrated, report.duplicates), (1, 1));

    let stats = lib.catalog().stats().unwrap();
    assert_eq!((stats.items, stats.blobs), (1, 1));
    assert!(lib.catalog().item_get(&placeholder).unwrap().is_none());
    assert_eq!(
        lib.catalog()
            .item_redirect(&placeholder)
            .unwrap()
            .as_deref(),
        Some(existing.as_str())
    );
    let kept = lib.catalog().item_get(&existing).unwrap().unwrap();
    assert_eq!(
        kept.item.path.iter().map(|n| n.id).collect::<Vec<_>>(),
        leaf,
        "the decision carried over"
    );
    assert_eq!(kept.item.status, "accepted");
    assert!(kept.item.has_duplicates && !kept.item.online_only);
    assert_eq!(
        item_at(&lib, "Backup/copy of saga.pdf").item.uid,
        existing,
        "the copy is a duplicate of the existing item"
    );
}

#[test]
fn placeholders_are_skipped_by_organize_covers_and_duplicates() {
    let (dir, mut lib) = library(&[("Image/Saga/Saga v01.pdf", SAGA_1)]);
    write(dir.path(), "Downloads/.Saga v02.pdf.icloud", b"stub");
    write(dir.path(), "Old/.Saga v02.pdf.icloud", b"stub");
    scan_and_analyze(&mut lib);
    let uid = item_at(&lib, "Downloads/Saga v02.pdf").item.uid;
    let other = item_at(&lib, "Old/Saga v02.pdf").item.uid;
    assert_ne!(
        uid, other,
        "two never-read files are two items, not duplicates"
    );
    lib.item_assign_path(&uid, &["Image", "Saga"], Map::new())
        .unwrap();

    let plan = lib.plan(&PlanScope::All).unwrap();
    assert!(plan.moves.iter().all(|m| m.item_uid != uid), "never moved");
    let skipped: Vec<_> = plan.skipped.iter().filter(|s| s.item_uid == uid).collect();
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].reason, CLOUD_REASON);
    assert_eq!(skipped[0].path.as_deref(), Some("Downloads/Saga v02.pdf"));
    assert!(plan.items.iter().any(|i| i.uid == uid && !i.complete));

    let id = item_at(&lib, "Downloads/Saga v02.pdf").item.id;
    assert!(lib.catalog().cover_hashes(&[id]).unwrap().is_empty());
    assert!(lib.catalog().duplicates().unwrap().is_empty());
    assert_eq!(count(&lib, ItemList::Duplicates), 0);
}

#[test]
fn dehydrated_known_file_keeps_its_item() {
    let (dir, mut lib) = library(&[("Image/Saga/Saga v01.pdf", SAGA_1)]);
    scan_and_analyze(&mut lib);
    let uid = item_at(&lib, "Image/Saga/Saga v01.pdf").item.uid;

    dehydrate(dir.path(), "Image/Saga/Saga v01.pdf", true);
    let report = scan(&mut lib);
    assert_eq!(
        (report.pending, report.online_only, report.added),
        (1, 0, 0)
    );
    let item = item_at(&lib, "Image/Saga/Saga v01.pdf");
    assert_eq!(item.item.uid, uid);
    assert_eq!(item.blobs.len(), 1, "content still known");
    assert!(item.placeholders.is_empty());
    assert!(item.item.online_only, "nothing of it is on this computer");
    assert_eq!(lib.catalog().stats().unwrap().items, 1);

    // Back on this computer: the same item, present again.
    hydrate(dir.path(), "Image/Saga/Saga v01.pdf", SAGA_1);
    scan(&mut lib);
    let item = item_at(&lib, "Image/Saga/Saga v01.pdf");
    assert_eq!(item.item.uid, uid);
    assert!(!item.item.online_only);
}

#[test]
fn known_file_changed_while_online_only_stays_with_its_item() {
    let (dir, mut lib) = library(&[("Image/Saga/Saga v01.pdf", SAGA_1)]);
    scan_and_analyze(&mut lib);
    let uid = item_at(&lib, "Image/Saga/Saga v01.pdf").item.uid;
    dehydrate(dir.path(), "Image/Saga/Saga v01.pdf", false);
    let report = scan(&mut lib);
    assert_eq!(report.online_only, 1, "its content is not known any more");
    assert_eq!(lib.catalog().stats().unwrap().items, 1, "no second item");
    assert_eq!(item_at(&lib, "Image/Saga/Saga v01.pdf").item.uid, uid);

    hydrate(
        dir.path(),
        "Image/Saga/Saga v01.pdf",
        b"%PDF-1.4 saga v1, fixed",
    );
    scan(&mut lib);
    let item = item_at(&lib, "Image/Saga/Saga v01.pdf");
    assert_eq!(item.item.uid, uid);
    assert!(!item.item.online_only);
    assert_eq!(lib.catalog().stats().unwrap().items, 1);
}

#[test]
fn vanished_placeholder_is_missing_and_moved_one_follows() {
    let (dir, mut lib) = library(&[("Image/Saga/Saga v01.pdf", SAGA_1)]);
    write(dir.path(), "Image/Saga/.Saga v02.pdf.icloud", b"stub");
    write(
        dir.path(),
        "Image/Saga/.Saga v03.pdf.icloud",
        b"a longer stub",
    );
    scan_and_analyze(&mut lib);
    let v2 = item_at(&lib, "Image/Saga/Saga v02.pdf").item.uid;
    let v3 = item_at(&lib, "Image/Saga/Saga v03.pdf").item.uid;

    // v02 deleted; v03 moved to another folder while online-only.
    fs::remove_file(dir.path().join("Image/Saga/.Saga v02.pdf.icloud")).unwrap();
    let old = dir.path().join("Image/Saga/.Saga v03.pdf.icloud");
    fs::create_dir_all(dir.path().join("Other")).unwrap();
    fs::rename(&old, dir.path().join("Other/.Saga v03.pdf.icloud")).unwrap();
    let report = scan(&mut lib);
    assert_eq!((report.removed, report.renamed), (1, 1));

    let gone = lib.catalog().item_get(&v2).unwrap().unwrap();
    assert!(gone.item.has_missing && !gone.item.online_only);
    assert_eq!(gone.placeholders[0].state, "missing");
    assert_eq!(count(&lib, ItemList::Missing), 1);
    assert_eq!(item_at(&lib, "Other/Saga v03.pdf").item.uid, v3);
    assert_eq!(lib.catalog().stats().unwrap().items, 3);
}
