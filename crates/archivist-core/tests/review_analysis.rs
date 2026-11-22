//! Regression tests for the analysis and extraction findings of the second review in
//! `docs/review.md` (one test per reproduced finding, named after its id).

use archivist_core::{Error, Library, NoProgress, Suggestion, SuggestionFilter, HIGH_CONFIDENCE};
use serde_json::Map;
use std::{
    fs,
    io::Write,
    path::Path,
    sync::atomic::AtomicBool,
    time::{Duration, SystemTime},
};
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

fn scan(lib: &mut Library) {
    let report = lib.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

fn analyze(lib: &mut Library) -> archivist_core::AnalyzeReport {
    lib.analyze(&NoProgress, &AtomicBool::new(false)).unwrap()
}

fn uid_of(lib: &Library, rel: &str) -> String {
    lib.catalog()
        .location_get(rel)
        .unwrap()
        .unwrap_or_else(|| panic!("no location {rel}"))
        .item_uid
        .unwrap()
}

fn suggestion(lib: &Library, rel: &str) -> Option<Suggestion> {
    lib.catalog().suggestion_get(&uid_of(lib, rel)).unwrap()
}

fn path_names(s: &Suggestion) -> String {
    s.path
        .iter()
        .map(|n| n.name.as_str())
        .collect::<Vec<_>>()
        .join("/")
}

fn cbz(comicinfo: Option<&str>, salt: &str) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut out);
        // Stored, so a test can swap a value for another of the same length in place.
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("page001.jpg", options).unwrap();
        zip.write_all(salt.as_bytes()).unwrap();
        if let Some(xml) = comicinfo {
            zip.start_file("ComicInfo.xml", options).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    out.into_inner()
}

fn comicinfo(series: &str, publisher: &str) -> String {
    format!("<ComicInfo><Series>{series}</Series><Publisher>{publisher}</Publisher></ComicInfo>")
}

#[test]
fn c17_values_without_letters_do_not_stop_analysis() {
    archivist_core::home::isolate_for_tests();
    // A file name with no letters or digits.
    let (_dir, mut lib) = library("comics", &["Image/!!!.cbz", "Image/Saga/Saga v01.cbz"]);
    scan(&mut lib);
    analyze(&mut lib);
    let saga = suggestion(&lib, "Image/Saga/Saga v01.cbz").expect("Saga is suggested");
    assert_eq!(path_names(&saga), "Image/Saga");
    let odd = suggestion(&lib, "Image/!!!.cbz");
    assert!(
        odd.as_ref().is_none_or(|s| s.path.len() < 2),
        "{odd:?} has a series"
    );
    // Stable on the next run, too.
    analyze(&mut lib);

    // An embedded value with no letters.
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "In/a.cbz",
        &cbz(Some(&comicinfo("Saga", "?")), "a"),
    );
    write(
        dir.path(),
        "In/b.cbz",
        &cbz(Some(&comicinfo("!!!", "…")), "b"),
    );
    let mut lib = Library::create(dir.path(), "Test", "comics").unwrap();
    scan(&mut lib);
    analyze(&mut lib);
    analyze(&mut lib);
    for rel in ["In/a.cbz", "In/b.cbz"] {
        if let Some(s) = suggestion(&lib, rel) {
            assert!(
                s.path.iter().all(|n| n.name != "?" && n.name != "!!!"),
                "{rel}: {}",
                path_names(&s)
            );
        }
    }

    // Typed by the user: refused like a direct create.
    let uid = uid_of(&lib, "In/a.cbz");
    let err = lib
        .item_assign_path(&uid, &["Image", "!!!"], Map::new())
        .unwrap_err();
    assert!(matches!(err, Error::InvalidOntology(_)), "{err}");
    assert!(lib
        .catalog()
        .node_find("publisher", None, "Image")
        .unwrap()
        .is_none());
}

fn items_with_blobs(lib: &Library) -> Vec<usize> {
    let page = lib
        .catalog()
        .items_query(&archivist_core::ItemFilter::default(), None, 100)
        .unwrap();
    let mut counts: Vec<usize> = page
        .items
        .iter()
        .map(|i| lib.catalog().item_get(&i.uid).unwrap().unwrap().blobs.len())
        .collect();
    counts.sort_unstable();
    counts
}

#[test]
fn c18_chained_supplements_become_one_item() {
    archivist_core::home::isolate_for_tests();
    for files in [
        [
            "Big_Book.pdf",
            "Big_Book_Maps.pdf",
            "Big_Book_Maps_Player.png",
        ],
        // The other processing order: the chain's tail sorts first.
        [
            "Big Zed - Maps - Player.png",
            "Big Zed - Maps.pdf",
            "Big Zed.pdf",
        ],
    ] {
        let (_dir, mut lib) = library("ttrpg", &files);
        scan(&mut lib);
        analyze(&mut lib);
        assert_eq!(items_with_blobs(&lib), [3], "{files:?}");
    }
}

#[test]
fn c19_fuzzy_matches_stay_fuzzy_in_later_rounds() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    for (rel, salt) in [
        ("Marvel/Wolverine/Wolverine v01.cbz", "w1"),
        ("Marvel/Wolverine/Wolverine v02.cbz", "w2"),
        ("Marvel/Wolverines/Wolverines v01.cbz", "ws"),
    ] {
        write(dir.path(), rel, &cbz(None, salt));
    }
    let mut lib = Library::create(dir.path(), "Test", "comics").unwrap();
    scan(&mut lib);
    analyze(&mut lib);
    let s = suggestion(&lib, "Marvel/Wolverines/Wolverines v01.cbz").unwrap();
    if path_names(&s) == "Marvel/Wolverine" {
        assert!(s.confidence < HIGH_CONFIDENCE, "{}", s.confidence);
    }
    assert!(!s.confident() || path_names(&s) == "Marvel/Wolverines");
}

#[test]
fn c20_alt_formats_need_the_same_year() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library(
        "comics",
        &[
            "DC/Batman/Batman 001 (2011).cbz",
            "DC/Batman/Batman 001 (2016).cbr",
            "DC/Batman/Batman 002 (2016).cbz",
            "DC/Batman/Batman 002 (2016).pdf",
        ],
    );
    scan(&mut lib);
    analyze(&mut lib);
    let a = uid_of(&lib, "DC/Batman/Batman 001 (2011).cbz");
    let b = uid_of(&lib, "DC/Batman/Batman 001 (2016).cbr");
    assert_ne!(a, b);
    // Same issue and year in two formats is still one item.
    assert_eq!(
        uid_of(&lib, "DC/Batman/Batman 002 (2016).cbz"),
        uid_of(&lib, "DC/Batman/Batman 002 (2016).pdf")
    );
}

fn set_mtime(path: &Path, time: SystemTime) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

fn comicinfo_series(lib: &Library, rel: &str) -> Vec<String> {
    let detail = lib.catalog().item_get(&uid_of(lib, rel)).unwrap().unwrap();
    detail
        .signals
        .iter()
        .filter(|s| s.source == "comicinfo" && s.key == "series")
        .map(|s| s.value.clone())
        .collect()
}

#[test]
fn c21_extracted_details_belong_to_the_scanned_content() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let rel = "In/x.cbz";
    let abs = dir.path().join(rel);
    let original = cbz(Some(&comicinfo("Original", "Image")), "original");
    let replacement = cbz(Some(&comicinfo("Replacement", "Marvel")), "replacement!");
    write(dir.path(), rel, &original);
    let then = SystemTime::now() - Duration::from_secs(3600);
    set_mtime(&abs, then);
    let mut lib = Library::create(dir.path(), "Test", "comics").unwrap();
    scan(&mut lib);

    // Replaced between scan and analysis: not read, reported.
    fs::write(&abs, &replacement).unwrap();
    set_mtime(&abs, then + Duration::from_secs(120));
    let report = analyze(&mut lib);
    assert!(
        report
            .extract
            .errors
            .iter()
            .any(|(path, message)| path == rel && message.contains("scan again")),
        "{:?}",
        report.extract.errors
    );
    assert_eq!(report.extract.changed, 1);
    assert!(comicinfo_series(&lib, rel).is_empty());

    // The original is back: its own details, read now.
    fs::write(&abs, &original).unwrap();
    set_mtime(&abs, then + Duration::from_secs(240));
    scan(&mut lib);
    analyze(&mut lib);
    assert_eq!(comicinfo_series(&lib, rel), ["Original"]);

    // The same contract with the same size (only the time differs).
    let same_size = {
        let mut bytes = original.clone();
        let at = bytes.windows(8).position(|w| w == b"Original").unwrap();
        bytes[at..at + 8].copy_from_slice(b"Imposter");
        bytes
    };
    let other = "In/y.cbz";
    write(
        dir.path(),
        other,
        &cbz(Some(&comicinfo("Other", "DC")), "other"),
    );
    scan(&mut lib);
    fs::write(dir.path().join(other), &same_size).unwrap();
    set_mtime(&dir.path().join(other), then + Duration::from_secs(600));
    let report = analyze(&mut lib);
    assert_eq!(report.extract.changed, 1, "{:?}", report.extract.errors);
    assert!(comicinfo_series(&lib, other).is_empty());
}

#[test]
fn c2_proposed_nodes_are_not_known_names_within_a_run() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library(
        "ttrpg",
        &[
            "Kingdoms of Ash/Kingdoms of Ash - Core Rulebook.pdf",
            "Kingdoms of Ash/Kingdoms of Ash - Monsters.pdf",
            "Kingdoms of Ash/Lost Mine.pdf",
            "Frobnitz/Frobnitz - Quickstart.pdf",
        ],
    );
    scan(&mut lib);
    let report = analyze(&mut lib);
    assert!(!report.unsettled);
    let page = lib
        .catalog()
        .suggestions_list(&SuggestionFilter::default(), None, 100)
        .unwrap();
    for s in &page.suggestions {
        // Nothing here is confirmed, and only categories are seeded: a suggestion made
        // of nodes analysis proposed itself is never bulk-acceptable.
        if s.path.len() < 2 {
            assert!(
                s.confidence < HIGH_CONFIDENCE,
                "{} at {}",
                path_names(s),
                s.confidence
            );
        }
    }
}

#[test]
fn c31_rejections_follow_their_parent() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library("comics", &["Baz/Bar/Bar v01.cbz"]);
    scan(&mut lib);
    let foo = lib
        .catalog_mut()
        .node_create("publisher", None, "Foo", "confirmed")
        .unwrap();
    let bar = lib
        .catalog_mut()
        .node_create("series", Some(foo), "Bar", "proposed")
        .unwrap();
    lib.catalog_mut().node_reject(bar).unwrap();
    lib.catalog_mut().node_reject(foo).unwrap();
    // A new publisher may get Foo's id; the rejection of "Bar" under Foo must not
    // apply to it.
    let baz = lib
        .catalog_mut()
        .node_create("publisher", None, "Baz", "confirmed")
        .unwrap();
    assert_eq!(baz, foo, "SQLite reuses the highest id");
    analyze(&mut lib);
    let s = suggestion(&lib, "Baz/Bar/Bar v01.cbz").expect("suggested");
    assert_eq!(path_names(&s), "Baz/Bar");
}

#[test]
fn c31_a_rejected_seed_does_not_come_back_through_an_edition() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library("ttrpg", &["Pathfinder/Pathfinder Core.pdf"]);
    scan(&mut lib);
    analyze(&mut lib);
    let s = suggestion(&lib, "Pathfinder/Pathfinder Core.pdf").unwrap();
    assert!(
        path_names(&s).starts_with("Pathfinder"),
        "{}",
        path_names(&s)
    );
    let pathfinder = s.path[0].id;
    lib.catalog_mut().node_reject(pathfinder).unwrap();

    let dir = _dir;
    write(dir.path(), "In/PF2e Core Rulebook.pdf", b"pf2e core");
    scan(&mut lib);
    analyze(&mut lib);
    let s = suggestion(&lib, "In/PF2e Core Rulebook.pdf");
    assert!(
        s.as_ref()
            .is_none_or(|s| !path_names(s).starts_with("Pathfinder")),
        "{:?}",
        s.map(|s| path_names(&s))
    );
}

#[test]
fn c31_a_rejected_tag_value_stays_rejected() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let xml = "<ComicInfo><Series>Saga</Series><Publisher>Image</Publisher>\
               <Genre>Space Opera</Genre></ComicInfo>";
    write(dir.path(), "Image/Saga/Saga v01.cbz", &cbz(Some(xml), "s1"));
    let mut lib = Library::create(dir.path(), "Test", "comics").unwrap();
    scan(&mut lib);
    analyze(&mut lib);
    let uid = uid_of(&lib, "Image/Saga/Saga v01.cbz");
    let tag = lib
        .catalog()
        .item_tags(&uid)
        .unwrap()
        .into_iter()
        .find(|t| t.name == "Space Opera")
        .expect("genre tag from ComicInfo");
    lib.catalog_mut().node_reject(tag.id).unwrap();
    analyze(&mut lib);
    let names: Vec<String> = lib
        .catalog()
        .item_tags(&uid)
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert!(!names.contains(&"Space Opera".to_owned()), "{names:?}");
    assert!(lib
        .catalog()
        .node_find("genre", None, "Space Opera")
        .unwrap()
        .is_none());
    // The user can still add it by hand.
    let seed = std::collections::BTreeMap::new();
    lib.catalog_mut()
        .item_tag_add(&uid, "genre", "Space Opera", &seed)
        .unwrap();
}

#[test]
fn c33_a_refused_assignment_leaves_no_places() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library("comics", &["In/x1.cbz"]);
    scan(&mut lib);
    analyze(&mut lib);
    let uid = uid_of(&lib, "In/x1.cbz");
    let options = archivist_core::AssignOptions {
        teach: vec!["nothing analysis found".into()],
    };
    let err = lib
        .item_assign_path_with(&uid, &["Brand New", "Series"], Map::new(), &options)
        .unwrap_err();
    assert!(matches!(err, Error::Conflict(_)), "{err}");
    assert!(lib
        .catalog()
        .node_find("publisher", None, "Brand New")
        .unwrap()
        .is_none());
}

#[test]
fn c33_items_without_files_lose_their_suggestion() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut lib) = library(
        "comics",
        &["Image/Saga/Saga v01.cbz", "Image/Saga/Saga v02.cbz"],
    );
    scan(&mut lib);
    analyze(&mut lib);
    let gone = uid_of(&lib, "Image/Saga/Saga v02.cbz");
    assert!(lib.catalog().suggestion_get(&gone).unwrap().is_some());
    fs::remove_file(dir.path().join("Image/Saga/Saga v02.cbz")).unwrap();
    scan(&mut lib);
    // Even before analysis runs again, "accept all" leaves it.
    assert_eq!(lib.catalog_mut().accept_all(0.0).unwrap(), 1);
    assert_eq!(
        lib.catalog().item_get(&gone).unwrap().unwrap().item.status,
        "proposed"
    );
    analyze(&mut lib);
    assert!(lib.catalog().suggestion_get(&gone).unwrap().is_none());
    assert_eq!(
        lib.catalog().item_get(&gone).unwrap().unwrap().item.status,
        "inbox"
    );
}

fn blob_count(lib: &Library, uid: &str) -> usize {
    lib.catalog().item_get(uid).unwrap().unwrap().blobs.len()
}

const STRAHD: &str = "D&D/5e/Adventures/Curse of Strahd";

#[test]
fn c9_files_added_to_an_accepted_product_can_be_undone() {
    archivist_core::home::isolate_for_tests();
    let main = format!("{STRAHD}/Curse of Strahd.pdf");
    let (dir, mut lib) = library("ttrpg", &[&main]);
    scan(&mut lib);
    analyze(&mut lib);
    assert_eq!(lib.catalog_mut().accept_all(0.0).unwrap(), 1);
    let product = uid_of(&lib, &main);
    write(dir.path(), &format!("{STRAHD}/Maps/castle.jpg"), b"castle");
    write(
        dir.path(),
        &format!("{STRAHD}/Maps/village.jpg"),
        b"village",
    );
    scan(&mut lib);
    analyze(&mut lib);
    assert_eq!(blob_count(&lib, &product), 3);
    let added = lib.catalog().attachments_list().unwrap();
    assert_eq!(added.len(), 2, "{added:?}");
    assert!(added
        .iter()
        .all(|a| a.state == "added" && a.item_uid == product && a.item_title == "Curse of Strahd"));

    // Keep one, undo the other: it becomes an item of its own and stays one.
    let castle = added
        .iter()
        .find(|a| a.path.ends_with("castle.jpg"))
        .unwrap();
    let village = added
        .iter()
        .find(|a| a.path.ends_with("village.jpg"))
        .unwrap();
    assert_eq!(
        lib.catalog_mut()
            .attachment_decide(&castle.hash, true)
            .unwrap(),
        product
    );
    let own = lib
        .catalog_mut()
        .attachment_decide(&village.hash, false)
        .unwrap();
    assert_ne!(own, product);
    assert_eq!(blob_count(&lib, &product), 2);
    analyze(&mut lib);
    assert_eq!(blob_count(&lib, &product), 2);
    assert_eq!(uid_of(&lib, &format!("{STRAHD}/Maps/village.jpg")), own);
    assert!(lib.catalog().attachments_list().unwrap().is_empty());
    let item = lib.catalog().item_get(&product).unwrap().unwrap();
    assert_eq!(item.item.status, "accepted");
    assert!(item.blobs[0].preferred && item.blobs[0].role == "main");
}

#[test]
fn c9_late_files_of_a_hand_grouped_product_are_offered() {
    archivist_core::home::isolate_for_tests();
    let main = format!("{STRAHD}/Curse of Strahd.pdf");
    let castle = format!("{STRAHD}/Maps/castle.jpg");
    let (dir, mut lib) = library("ttrpg", &[&main, &castle]);
    scan(&mut lib);
    analyze(&mut lib);
    let product = uid_of(&lib, &main);
    assert_eq!(uid_of(&lib, &castle), product);
    // Grouped by hand from now on: the castle map is its own item.
    let castle_hash = lib
        .catalog()
        .location_get(&castle)
        .unwrap()
        .unwrap()
        .hash
        .unwrap();
    lib.catalog_mut()
        .item_split(&product, &[castle_hash])
        .unwrap();

    let village = format!("{STRAHD}/Maps/village.jpg");
    let handout = format!("{STRAHD}/Handouts/letter.png");
    write(dir.path(), &village, b"village");
    write(dir.path(), &handout, b"letter");
    scan(&mut lib);
    analyze(&mut lib);
    // Not joined behind the user's back, but offered.
    assert_eq!(blob_count(&lib, &product), 1);
    let offered = lib.catalog().attachments_list().unwrap();
    let mut paths: Vec<&str> = offered.iter().map(|a| a.path.as_str()).collect();
    paths.sort_unstable();
    assert_eq!(paths, [handout.as_str(), village.as_str()], "{offered:?}");
    assert!(offered
        .iter()
        .all(|a| a.state == "offered" && a.item_uid == product && a.file_item_uid.is_some()));

    let find = |path: &str| offered.iter().find(|a| a.path == path).unwrap().clone();
    let v = find(&village);
    assert_eq!(
        lib.catalog_mut().attachment_decide(&v.hash, true).unwrap(),
        product
    );
    assert_eq!(uid_of(&lib, &village), product);
    let h = find(&handout);
    let own = lib.catalog_mut().attachment_decide(&h.hash, false).unwrap();
    assert_eq!(Some(own.clone()), h.file_item_uid);
    analyze(&mut lib);
    assert!(lib.catalog().attachments_list().unwrap().is_empty());
    assert_eq!(uid_of(&lib, &handout), own);
    assert_eq!(blob_count(&lib, &product), 2);
    // A decision is made once.
    assert!(lib.catalog_mut().attachment_decide(&h.hash, true).is_err());
}
