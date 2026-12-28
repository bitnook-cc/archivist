//! End-to-end scan behaviour on real temporary folders (design §4.1).

use archivist_core::{
    catalog::ItemSummary, ContentHash, ItemFilter, Library, LibraryConfig, NoProgress, ScanConfig,
    ScanPhase, ScanProgress, ScanReport, META_DIR,
};
use std::{
    fs,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::Instant,
};
use tempfile::TempDir;

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// A library of the `comics` preset (extensions cbz, cbr, cb7, pdf, epub).
fn library(files: &[(&str, &[u8])]) -> (TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    for (rel, content) in files {
        write(dir.path(), rel, content);
    }
    let library = Library::create(dir.path(), "Test", "comics").unwrap();
    (dir, library)
}

/// Rewrite `[scan]` in library.toml and reopen.
fn with_scan_config(dir: &TempDir, library: Library, scan: ScanConfig) -> Library {
    drop(library);
    let path = dir.path().join(META_DIR).join("library.toml");
    let mut config: LibraryConfig = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    config.scan = scan;
    fs::write(&path, toml::to_string(&config).unwrap()).unwrap();
    Library::open(dir.path()).unwrap()
}

fn scan(library: &mut Library) -> ScanReport {
    let report = library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert!(
        report.errors.is_empty(),
        "unexpected errors: {:?}",
        report.errors
    );
    report
}

fn all_items(library: &Library) -> Vec<ItemSummary> {
    library
        .catalog()
        .items_query(&ItemFilter::default(), None, 1000)
        .unwrap()
        .items
}

fn present_paths(library: &Library) -> Vec<String> {
    let mut paths = Vec::new();
    for item in all_items(library) {
        let detail = library.catalog().item_get(&item.uid).unwrap().unwrap();
        for blob in detail.blobs {
            for loc in blob.locations {
                if loc.state == "present" {
                    paths.push(loc.path);
                }
            }
        }
    }
    paths.sort();
    paths
}

const SAGA: &[u8] = b"%PDF-1.4 saga volume one";
const WATCHMEN: &[u8] = b"PK\x03\x04 watchmen";
const MAUS: &[u8] = b"maus maus maus";

fn three_comics() -> (TempDir, Library) {
    library(&[
        ("Image/Saga/Saga_v01.pdf", SAGA),
        ("DC/Watchmen.cbz", WATCHMEN),
        ("Maus.epub", MAUS),
        ("notes.txt", b"not a comic"),
        ("Image/Thumbs.db", b"junk"),
        ("Image/desktop.ini", b"junk"),
        (".hidden.pdf", b"dotfile"),
        (".stuff/inside.pdf", b"dot folder"),
    ])
}

#[test]
fn first_scan_catalogs_matching_files() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = three_comics();
    let report = scan(&mut lib);
    assert_eq!(report.added, 3);
    assert_eq!(report.hashed, 3);
    assert_eq!((report.removed, report.renamed, report.changed), (0, 0, 0));

    let stats = lib.catalog().stats().unwrap();
    assert_eq!((stats.items, stats.items_inbox, stats.blobs), (3, 3, 3));
    assert_eq!(stats.locations_present, 3);
    assert_eq!(
        stats.total_bytes,
        (SAGA.len() + WATCHMEN.len() + MAUS.len()) as u64
    );

    let titles: Vec<_> = all_items(&lib).into_iter().map(|i| i.title).collect();
    assert_eq!(titles, ["Maus", "Saga v01", "Watchmen"]);
    assert_eq!(
        present_paths(&lib),
        ["DC/Watchmen.cbz", "Image/Saga/Saga_v01.pdf", "Maus.epub"]
    );

    let saga = &all_items(&lib)[1];
    let detail = lib.catalog().item_get(&saga.uid).unwrap().unwrap();
    assert_eq!(detail.blobs.len(), 1);
    assert_eq!(detail.blobs[0].hash, ContentHash::from(blake3::hash(SAGA)));
    assert_eq!(detail.blobs[0].media_type, "application/pdf");
    assert_eq!(detail.item.status, "inbox");
}

#[test]
fn rescan_uses_stat_cache() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = three_comics();
    scan(&mut lib);
    let report = scan(&mut lib);
    assert_eq!(report.hashed, 0);
    assert_eq!(report.unchanged, 3);
    assert_eq!(report.added + report.removed + report.changed, 0);
}

#[test]
fn rename_outside_the_app_keeps_identity() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut lib) = three_comics();
    scan(&mut lib);
    let before = all_items(&lib);
    let saga_uid = before[1].uid.clone();

    fs::create_dir_all(dir.path().join("Image/Saga Deluxe")).unwrap();
    fs::rename(
        dir.path().join("Image/Saga/Saga_v01.pdf"),
        dir.path().join("Image/Saga Deluxe/Saga Vol 1.pdf"),
    )
    .unwrap();
    let report = scan(&mut lib);
    assert_eq!(report.renamed, 1);
    assert_eq!((report.added, report.removed, report.duplicates), (0, 0, 0));

    let stats = lib.catalog().stats().unwrap();
    assert_eq!(
        (stats.items, stats.blobs, stats.locations_present),
        (3, 3, 3)
    );
    assert_eq!(stats.locations_missing, 0);

    let detail = lib.catalog().item_get(&saga_uid).unwrap().unwrap();
    assert_eq!(detail.item.title, "Saga v01", "item kept its title");
    assert_eq!(detail.blobs[0].hash, ContentHash::from(blake3::hash(SAGA)));
    let paths: Vec<_> = detail.blobs[0].locations.iter().map(|l| &l.path).collect();
    assert_eq!(paths, ["Image/Saga Deluxe/Saga Vol 1.pdf"]);

    // Search follows the new path.
    let hits = lib
        .catalog()
        .items_query(
            &ItemFilter {
                text: Some("deluxe".into()),
                ..ItemFilter::default()
            },
            None,
            10,
        )
        .unwrap();
    assert_eq!(hits.items.len(), 1);
    assert_eq!(hits.items[0].uid, saga_uid);
}

#[test]
fn duplicate_copy_is_one_blob_two_locations() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut lib) = three_comics();
    scan(&mut lib);
    fs::copy(
        dir.path().join("Maus.epub"),
        dir.path().join("DC/Maus copy.epub"),
    )
    .unwrap();
    let report = scan(&mut lib);
    assert_eq!(report.duplicates, 1);
    assert_eq!(report.added, 0);

    let stats = lib.catalog().stats().unwrap();
    assert_eq!(
        (stats.items, stats.blobs, stats.locations_present),
        (3, 3, 4)
    );
    assert_eq!(stats.duplicate_groups, 1);
    assert_eq!(stats.unique_bytes + MAUS.len() as u64, stats.total_bytes);

    let dups = lib.catalog().duplicates().unwrap();
    assert_eq!(dups.len(), 1);
    assert_eq!(dups[0].hash, ContentHash::from(blake3::hash(MAUS)));
    assert_eq!(dups[0].paths, ["DC/Maus copy.epub", "Maus.epub"]);
    assert_eq!(dups[0].item_title.as_deref(), Some("Maus"));
}

#[test]
fn duplicates_in_first_scan() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library(&[("a.pdf", SAGA), ("b/a.pdf", SAGA)]);
    let report = scan(&mut lib);
    assert_eq!((report.added, report.duplicates), (1, 1));
    let stats = lib.catalog().stats().unwrap();
    assert_eq!(
        (stats.items, stats.blobs, stats.locations_present),
        (1, 1, 2)
    );
}

#[test]
fn modified_content_supersedes_and_keeps_item() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut lib) = three_comics();
    scan(&mut lib);
    let saga_uid = all_items(&lib)[1].uid.clone();

    let updated = b"%PDF-1.4 saga volume one, metadata rewritten by another app";
    write(dir.path(), "Image/Saga/Saga_v01.pdf", updated);
    let report = scan(&mut lib);
    assert_eq!(report.changed, 1);
    assert_eq!(report.hashed, 1);
    assert_eq!((report.added, report.removed, report.renamed), (0, 0, 0));

    let stats = lib.catalog().stats().unwrap();
    assert_eq!(
        (stats.items, stats.blobs, stats.locations_present),
        (3, 4, 3)
    );

    let detail = lib.catalog().item_get(&saga_uid).unwrap().unwrap();
    assert_eq!(
        detail.blobs.len(),
        2,
        "old and new content both belong to the item"
    );
    let new = detail
        .blobs
        .iter()
        .find(|b| b.hash == ContentHash::from(blake3::hash(updated)))
        .unwrap();
    assert_eq!(new.supersedes, Some(ContentHash::from(blake3::hash(SAGA))));
    assert_eq!(new.locations[0].path, "Image/Saga/Saga_v01.pdf");
    let old = detail.blobs.iter().find(|b| b.hash != new.hash).unwrap();
    assert!(old.locations.is_empty());
}

#[test]
fn deleted_file_becomes_missing_and_can_come_back() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut lib) = three_comics();
    scan(&mut lib);
    let watchmen = dir.path().join("DC/Watchmen.cbz");
    fs::remove_file(&watchmen).unwrap();

    let report = scan(&mut lib);
    assert_eq!(report.removed, 1);
    let stats = lib.catalog().stats().unwrap();
    assert_eq!((stats.locations_present, stats.locations_missing), (2, 1));
    assert_eq!(stats.items, 3, "items survive missing files");

    let report = scan(&mut lib);
    assert_eq!(report.removed, 0, "already missing");

    // Reappearing elsewhere is a rename of the missing location.
    write(dir.path(), "Watchmen (restored).cbz", WATCHMEN);
    let report = scan(&mut lib);
    assert_eq!(report.renamed, 1);
    let stats = lib.catalog().stats().unwrap();
    assert_eq!(
        (
            stats.items,
            stats.locations_present,
            stats.locations_missing
        ),
        (3, 3, 0)
    );
}

#[test]
fn nested_library_is_skipped() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut lib) = three_comics();
    let nested = dir.path().join("Other");
    write(
        dir.path(),
        "Other/inner.pdf",
        b"belongs to the nested library",
    );
    drop(Library::create(&nested, "Nested", "comics").unwrap());

    let report = scan(&mut lib);
    assert_eq!(report.added, 3);
    assert!(!present_paths(&lib).iter().any(|p| p.starts_with("Other/")));
}

#[test]
fn ignore_globs_skip_files_and_folders() {
    archivist_core::home::isolate_for_tests();
    let (dir, lib) = three_comics();
    write(dir.path(), "DC/Scans in progress/wip.cbz", b"wip");
    write(dir.path(), "Image/Saga/Saga_v02.part.pdf", b"partial");
    let mut lib = with_scan_config(
        &dir,
        lib,
        ScanConfig {
            extensions: vec!["cbz".into(), "pdf".into(), "epub".into()],
            ignore: vec!["**/Scans in progress/**".into(), "*.part.pdf".into()],
            ..ScanConfig::default()
        },
    );
    let report = scan(&mut lib);
    assert_eq!(report.added, 3);
    assert_eq!(
        present_paths(&lib),
        ["DC/Watchmen.cbz", "Image/Saga/Saga_v01.pdf", "Maus.epub"]
    );
}

#[test]
fn extension_filter() {
    archivist_core::home::isolate_for_tests();
    let (dir, lib) = three_comics();
    write(dir.path(), "UPPER.PDF", b"upper case extension");
    let mut lib = with_scan_config(
        &dir,
        lib,
        ScanConfig {
            extensions: vec!["pdf".into()],
            ignore: vec![],
            ..ScanConfig::default()
        },
    );
    scan(&mut lib);
    assert_eq!(
        present_paths(&lib),
        ["Image/Saga/Saga_v01.pdf", "UPPER.PDF"]
    );

    // Empty list = every (non-junk, non-hidden) file.
    let mut lib = with_scan_config(&dir, lib, ScanConfig::default());
    scan(&mut lib);
    assert_eq!(
        present_paths(&lib),
        [
            "DC/Watchmen.cbz",
            "Image/Saga/Saga_v01.pdf",
            "Maus.epub",
            "UPPER.PDF",
            "notes.txt"
        ]
    );
}

#[test]
fn paths_are_nfc_normalized() {
    archivist_core::home::isolate_for_tests();
    // "é" written decomposed (e + combining acute).
    let (_dir, mut lib) = library(&[("Cafe\u{301}/Ame\u{301}lie.pdf", SAGA)]);
    scan(&mut lib);
    assert_eq!(present_paths(&lib), ["Caf\u{e9}/Am\u{e9}lie.pdf"]);
    // And a rescan still hits the stat cache.
    assert_eq!(scan(&mut lib).hashed, 0);
}

#[test]
fn pagination_returns_stable_pages() {
    archivist_core::home::isolate_for_tests();
    let files: Vec<(String, Vec<u8>)> = (0..25)
        .map(|i| {
            // Two files share each title to exercise the id tie-breaker.
            (
                format!("dir{}/Book {:02}.pdf", i % 2, i / 2),
                format!("content {i}").into_bytes(),
            )
        })
        .collect();
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_slice()))
        .collect();
    let (_dir, mut lib) = library(&refs);
    scan(&mut lib);

    let all = all_items(&lib);
    assert_eq!(all.len(), 25);
    let mut paged = Vec::new();
    let mut cursor = None;
    let mut pages = 0;
    loop {
        let page = lib
            .catalog()
            .items_query(&ItemFilter::default(), cursor.as_ref(), 10)
            .unwrap();
        pages += 1;
        assert!(page.items.len() <= 10);
        paged.extend(page.items);
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(pages, 3);
    assert_eq!(paged, all);
    let keys: Vec<_> = all.iter().map(|i| (i.title.to_lowercase(), i.id)).collect();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted);
}

#[test]
fn filter_by_status_and_text() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = three_comics();
    scan(&mut lib);
    let query = |text: Option<&str>, status: Option<&str>| {
        lib.catalog()
            .items_query(
                &ItemFilter {
                    text: text.map(Into::into),
                    status: status.map(Into::into),
                    ..ItemFilter::default()
                },
                None,
                50,
            )
            .unwrap()
            .items
            .len()
    };
    assert_eq!(query(Some("sag"), None), 1, "prefix match");
    assert_eq!(query(Some("image"), None), 1, "path match");
    assert_eq!(
        query(Some("\"(*"), None),
        3,
        "punctuation-only text is no filter"
    );
    assert_eq!(query(None, Some("inbox")), 3);
    assert_eq!(query(None, Some("filed")), 0);
    assert_eq!(query(Some("nothing-like-this"), None), 0);
}

#[test]
fn hash_prefix_resolution() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = three_comics();
    scan(&mut lib);
    let saga = ContentHash::from(blake3::hash(SAGA));
    let catalog = lib.catalog();
    assert_eq!(catalog.resolve_hash(&saga.to_string()).unwrap(), saga);
    assert_eq!(catalog.resolve_hash(&saga.to_hex()[..10]).unwrap(), saga);
    assert!(catalog.resolve_hash("b3:").is_err());
    assert!(catalog.resolve_hash("nothex").is_err());
}

#[test]
fn cancelled_scan_records_nothing_and_resumes() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = three_comics();
    let cancel = AtomicBool::new(true);
    let report = lib.scan(&NoProgress, &cancel).unwrap();
    assert!(report.cancelled);
    assert_eq!(lib.catalog().stats().unwrap().items, 0);

    cancel.store(false, Ordering::Relaxed);
    let report = lib.scan(&NoProgress, &cancel).unwrap();
    assert!(!report.cancelled);
    assert_eq!(report.added, 3);
}

#[test]
fn progress_is_reported() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = three_comics();
    let seen = Mutex::new(Vec::<ScanProgress>::new());
    let sink = |update: ScanProgress| seen.lock().unwrap().push(update);
    lib.scan(&sink, &AtomicBool::new(false)).unwrap();
    let seen = seen.into_inner().unwrap();
    let hashing: Vec<_> = seen
        .iter()
        .filter(|u| u.phase == ScanPhase::Hashing)
        .collect();
    assert_eq!(hashing.len(), 3);
    assert!(hashing
        .iter()
        .all(|u| u.total == 3 && u.current_path.is_some()));
    assert_eq!(hashing.iter().map(|u| u.done).max(), Some(3));
    assert_eq!(seen.last().unwrap().phase, ScanPhase::Finishing);
}

#[test]
fn icloud_stub_is_pending() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library(&[("Saga/.Saga v02.pdf.icloud", b"stub plist")]);
    let report = scan(&mut lib);
    assert_eq!((report.pending, report.hashed, report.added), (1, 0, 0));
    assert_eq!(report.online_only, 1);
    let stats = lib.catalog().stats().unwrap();
    // Never read, so no content; a placeholder item stands for it (tests/placeholders.rs).
    assert_eq!(
        (stats.locations_pending, stats.blobs, stats.items),
        (1, 0, 1)
    );
}

#[cfg(windows)]
#[test]
fn unreadable_file_is_reported_not_fatal() {
    archivist_core::home::isolate_for_tests();
    use std::os::windows::fs::OpenOptionsExt;
    let (dir, mut lib) = three_comics();
    // Hold the file open with no sharing so nobody else can read it.
    let _held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(dir.path().join("Maus.epub"))
        .unwrap();
    let report = lib.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert_eq!(report.added, 2);
    assert_eq!(report.errors.len(), 1);
    assert_eq!(report.errors[0].0, "Maus.epub");
}

/// `cargo test -p archivist-core --release -- --ignored --nocapture perf`
#[test]
#[ignore = "slow: creates 20k files"]
fn perf_scan_20k_files() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let start = Instant::now();
    for i in 0..20_000 {
        write(
            dir.path(),
            &format!("p{:02}/s{:03}/file {i}.pdf", i % 50, i % 400),
            format!("%PDF tiny file {i}").as_bytes(),
        );
    }
    println!("create files: {:?}", start.elapsed());
    let mut lib = Library::create(dir.path(), "Perf", "comics").unwrap();

    let start = Instant::now();
    let report = scan(&mut lib);
    println!(
        "cold scan:    {:?} ({} hashed)",
        start.elapsed(),
        report.hashed
    );
    assert_eq!(report.added, 20_000);

    let start = Instant::now();
    let report = scan(&mut lib);
    println!(
        "warm rescan:  {:?} ({} hashed)",
        start.elapsed(),
        report.hashed
    );
    assert_eq!(report.hashed, 0);
    assert_eq!(report.unchanged, 20_000);

    let start = Instant::now();
    let page = lib
        .catalog()
        .items_query(
            &ItemFilter {
                text: Some("file 1999".into()),
                ..ItemFilter::default()
            },
            None,
            100,
        )
        .unwrap();
    println!(
        "search:       {:?} ({} hits)",
        start.elapsed(),
        page.items.len()
    );
}

// Regression tests from the M1/M2 review ----------------------------------------------

#[test]
fn unreadable_root_is_an_error_not_a_mass_deletion() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let mut catalog = archivist_core::Catalog::open_in_memory().unwrap();
    let gone = dir.path().join("unplugged drive");
    let result = archivist_core::scan::scan(
        &mut catalog,
        &archivist_core::Roots::single(&gone),
        &ScanConfig::default(),
        &NoProgress,
        &AtomicBool::new(false),
        false,
        None,
    );
    assert!(result.is_err());
}

#[test]
fn mass_vanish_is_not_marked_missing_without_confirmation() {
    archivist_core::home::isolate_for_tests();
    let files: Vec<(String, Vec<u8>)> = (0..30)
        .map(|i| (format!("A/{i}.cbz"), format!("comic {i}").into_bytes()))
        .collect();
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_slice()))
        .collect();
    let (dir, mut lib) = library(&refs);
    scan(&mut lib);
    for i in 0..25 {
        fs::remove_file(dir.path().join(format!("A/{i}.cbz"))).unwrap();
    }
    let report = scan(&mut lib);
    assert!(report.suspicious_vanish);
    assert_eq!((report.vanished, report.removed), (25, 0));
    assert_eq!(lib.catalog().stats().unwrap().locations_missing, 0);
    let confirmed = lib
        .scan_confirm_missing(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(!confirmed.suspicious_vanish);
    assert_eq!(confirmed.removed, 25);
    // A few vanishing files are fine.
    fs::remove_file(dir.path().join("A/29.cbz")).unwrap();
    let report = scan(&mut lib);
    assert_eq!(report.removed, 1);
}

#[test]
fn nfd_names_keep_their_disk_spelling() {
    archivist_core::home::isolate_for_tests();
    let nfd = "Mo\u{308}rk Borg.epub";
    let (dir, mut lib) = library(&[(nfd, b"not really an epub")]);
    scan(&mut lib);
    let loc = lib
        .catalog()
        .location_get("Mörk Borg.epub")
        .unwrap()
        .unwrap();
    assert_eq!(loc.state, "present");
    // Opening by the catalog (NFC) path may fail on NTFS; the disk spelling works.
    assert!(dir.path().join(nfd).is_file());
    // Two files whose names differ only in normalization (possible on NTFS): one is
    // catalogued, the other reported, never silently dropped.
    write(dir.path(), "M\u{f6}rk Borg.epub", b"another file");
    let names = fs::read_dir(dir.path())
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".epub")
        })
        .count();
    let report = lib.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    if names == 2 {
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(report.errors[0].1.contains("normalization"));
    }
}

#[test]
fn edited_file_takes_over_the_preferred_flag() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut lib) = library(&[("S/a.cbz", b"main"), ("S/b.cbz", b"extra")]);
    scan(&mut lib);
    let items = all_items(&lib);
    let (a, b) = (items[0].uid.clone(), items[1].uid.clone());
    lib.catalog_mut().item_join(&a, &[&b]).unwrap();
    let b_hash = ContentHash::from(blake3::hash(b"extra"));
    lib.catalog_mut().item_split(&a, &[b_hash]).unwrap();
    let detail = lib.catalog().item_get(&a).unwrap().unwrap();
    assert!(detail.blobs[0].preferred);

    write(dir.path(), "S/a.cbz", b"main, edited");
    scan(&mut lib);
    let detail = lib.catalog().item_get(&a).unwrap().unwrap();
    let preferred: Vec<_> = detail.blobs.iter().filter(|b| b.preferred).collect();
    assert_eq!(preferred.len(), 1);
    assert_eq!(
        preferred[0].hash,
        ContentHash::from(blake3::hash(b"main, edited"))
    );
}

#[test]
fn copy_then_edit_makes_a_new_item() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut lib) = library(&[("S/A.cbz", b"original")]);
    scan(&mut lib);
    let original = all_items(&lib)[0].uid.clone();
    fs::copy(dir.path().join("S/A.cbz"), dir.path().join("S/A copy.cbz")).unwrap();
    scan(&mut lib);
    write(dir.path(), "S/A.cbz", b"original, edited");
    let report = scan(&mut lib);
    assert_eq!(report.changed, 0);
    let copy = lib.catalog().location_get("S/A copy.cbz").unwrap().unwrap();
    assert_eq!(copy.item_uid.as_deref(), Some(original.as_str()));
    let edited = lib.catalog().location_get("S/A.cbz").unwrap().unwrap();
    assert_ne!(edited.item_uid.as_deref(), Some(original.as_str()));
    let detail = lib.catalog().item_get(&original).unwrap().unwrap();
    assert!(detail.blobs.iter().all(|b| b.supersedes.is_none()));
}

#[test]
fn hard_links_are_not_duplicates() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut lib) = library(&[("S/a.cbz", b"linked")]);
    if fs::hard_link(dir.path().join("S/a.cbz"), dir.path().join("S/b.cbz")).is_err() {
        return; // filesystem without hard links
    }
    scan(&mut lib);
    let has_file_keys = lib
        .catalog()
        .location_get("S/a.cbz")
        .unwrap()
        .is_some_and(|_| cfg!(unix));
    if has_file_keys {
        assert!(lib.catalog().duplicates().unwrap().is_empty());
        assert_eq!(lib.catalog().stats().unwrap().duplicate_groups, 0);
    }
}

#[test]
fn joined_items_redirect_and_split_ignores_repeats() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut lib) = library(&[("S/a.cbz", b"a"), ("S/b.cbz", b"b"), ("S/c.cbz", b"c")]);
    scan(&mut lib);
    let uids: Vec<String> = all_items(&lib).into_iter().map(|i| i.uid).collect();
    lib.catalog_mut().item_join(&uids[0], &[&uids[1]]).unwrap();
    lib.catalog_mut().item_join(&uids[2], &[&uids[0]]).unwrap();
    // Both stale uids lead to the surviving item.
    assert_eq!(lib.catalog().item_resolve_uid(&uids[1]).unwrap(), uids[2]);
    assert_eq!(lib.catalog().item_resolve_uid(&uids[0]).unwrap(), uids[2]);

    let b = ContentHash::from(blake3::hash(b"b"));
    let new = lib.catalog_mut().item_split(&uids[2], &[b, b]).unwrap();
    assert_eq!(new.len(), 1);
    assert_eq!(
        all_items(&lib).iter().filter(|i| i.file_count == 0).count(),
        0
    );
}

/// `n` small, distinct files under `dir/`.
fn many_small(root: &Path, dir: &str, n: usize) {
    for i in 0..n {
        write(
            root,
            &format!("{dir}/{:02}/book {i:05}.pdf", i / 100),
            format!("%PDF-1.4 book {i}").as_bytes(),
        );
    }
}

#[test]
fn cancel_mid_walk_stops_at_once_and_marks_nothing_missing() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut lib) = three_comics();
    scan(&mut lib);
    // More than one walk progress report's worth of new files, and one known file gone.
    many_small(dir.path(), "New", 1_200);
    fs::remove_file(dir.path().join("Maus.epub")).unwrap();

    let cancel = AtomicBool::new(false);
    let cancelled_at = Mutex::new(None);
    let sink = |p: ScanProgress| {
        if p.phase == ScanPhase::Walking && !cancel.swap(true, Ordering::Relaxed) {
            *cancelled_at.lock().unwrap() = Some(Instant::now());
        }
    };
    let report = lib.scan(&sink, &cancel).unwrap();
    let took = cancelled_at.lock().unwrap().unwrap().elapsed();
    assert!(report.cancelled);
    assert!(took.as_millis() < 1_000, "{took:?}");
    let stats = lib.catalog().stats().unwrap();
    assert_eq!((stats.items, stats.locations_missing), (3, 0), "{stats:?}");

    // The next scan does it all.
    let report = lib.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert!(!report.cancelled);
    assert_eq!((report.added, report.removed), (1_200, 1));
}

#[test]
fn cancel_mid_hash_keeps_whole_batches_and_resumes() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut lib) = three_comics();
    scan(&mut lib);
    // A large file first (hashed in chunks on all cores), then three batches' worth.
    let big: Vec<u8> = (0..40 * 1024 * 1024)
        .map(|i: u32| (i % 253) as u8)
        .collect();
    write(dir.path(), "0 big/big.pdf", &big);
    many_small(dir.path(), "New", 700);
    fs::remove_file(dir.path().join("Maus.epub")).unwrap();

    let cancel = AtomicBool::new(false);
    let cancelled_at = Mutex::new(None);
    let sink = |p: ScanProgress| {
        // Past the first batch of 256, in the middle of the second.
        if p.phase == ScanPhase::Hashing && p.done >= 300 && !cancel.swap(true, Ordering::Relaxed) {
            *cancelled_at.lock().unwrap() = Some(Instant::now());
        }
    };
    let first = lib.scan(&sink, &cancel).unwrap();
    let took = cancelled_at.lock().unwrap().unwrap().elapsed();
    assert!(first.cancelled);
    assert!(took.as_millis() < 1_000, "{took:?}");
    assert!(first.errors.is_empty(), "{:?}", first.errors);
    assert!(
        (256..701).contains(&first.hashed),
        "whole batches are kept, the rest is not read: {}",
        first.hashed
    );
    // Everything hashed is recorded (no half batch), nothing is marked missing.
    let stats = lib.catalog().stats().unwrap();
    assert_eq!(stats.locations_missing, 0, "{stats:?}");
    assert_eq!(
        stats.locations_present,
        3 + first.hashed as u64,
        "{stats:?}"
    );

    // Resumable: the next scan reads only what was left.
    let rest = lib.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert!(!rest.cancelled);
    assert_eq!(first.hashed + rest.hashed, 701);
    assert_eq!(rest.removed, 1);
    let stats = lib.catalog().stats().unwrap();
    assert_eq!((stats.locations_present, stats.locations_missing), (703, 1));
}
