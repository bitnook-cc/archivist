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
    let (_dir, mut lib) = three_comics();
    scan(&mut lib);
    let report = scan(&mut lib);
    assert_eq!(report.hashed, 0);
    assert_eq!(report.unchanged, 3);
    assert_eq!(report.added + report.removed + report.changed, 0);
}

#[test]
fn rename_outside_the_app_keeps_identity() {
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
    let (dir, lib) = three_comics();
    write(dir.path(), "DC/Scans in progress/wip.cbz", b"wip");
    write(dir.path(), "Image/Saga/Saga_v02.part.pdf", b"partial");
    let mut lib = with_scan_config(
        &dir,
        lib,
        ScanConfig {
            extensions: vec!["cbz".into(), "pdf".into(), "epub".into()],
            ignore: vec!["**/Scans in progress/**".into(), "*.part.pdf".into()],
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
    let (dir, lib) = three_comics();
    write(dir.path(), "UPPER.PDF", b"upper case extension");
    let mut lib = with_scan_config(
        &dir,
        lib,
        ScanConfig {
            extensions: vec!["pdf".into()],
            ignore: vec![],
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
    // "é" written decomposed (e + combining acute).
    let (_dir, mut lib) = library(&[("Cafe\u{301}/Ame\u{301}lie.pdf", SAGA)]);
    scan(&mut lib);
    assert_eq!(present_paths(&lib), ["Caf\u{e9}/Am\u{e9}lie.pdf"]);
    // And a rescan still hits the stat cache.
    assert_eq!(scan(&mut lib).hashed, 0);
}

#[test]
fn pagination_returns_stable_pages() {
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
    let (_dir, mut lib) = three_comics();
    scan(&mut lib);
    let query = |text: Option<&str>, status: Option<&str>| {
        lib.catalog()
            .items_query(
                &ItemFilter {
                    text: text.map(Into::into),
                    status: status.map(Into::into),
                    node: None,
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
    let (_dir, mut lib) = library(&[("Saga/.Saga v02.pdf.icloud", b"stub plist")]);
    let report = scan(&mut lib);
    assert_eq!((report.pending, report.hashed, report.added), (1, 0, 0));
    let stats = lib.catalog().stats().unwrap();
    assert_eq!(
        (stats.locations_pending, stats.blobs, stats.items),
        (1, 0, 0)
    );
}

#[cfg(windows)]
#[test]
fn unreadable_file_is_reported_not_fatal() {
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
