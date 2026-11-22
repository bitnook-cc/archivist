//! Regression tests for the second review (`docs/review.md`, "Second review"): content
//! identity in the scan, the catalog lifecycle, snapshots and the machine stamp. One
//! test per reproduced finding, named after its id.

use archivist_core::{
    backup, stamp, Error, ItemFilter, Library, LibraryWarning, NoProgress, OpenOptions, ScanReport,
    META_DIR,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use tempfile::TempDir;

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn library(kind: &str, files: &[(&str, &[u8])]) -> (TempDir, Library) {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    for (rel, content) in files {
        write(dir.path(), rel, content);
    }
    let lib = Library::create(dir.path(), "Test", kind).unwrap();
    (dir, lib)
}

fn scan(lib: &mut Library) -> ScanReport {
    let report = lib.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    report
}

fn catalog_path(root: &Path) -> PathBuf {
    root.join(META_DIR).join("catalog.sqlite3")
}

/// Remove the catalog and its WAL files (as a sync client that has not delivered it).
fn remove_catalog(root: &Path) {
    let catalog = catalog_path(root);
    for suffix in ["", "-wal", "-shm"] {
        let _ = fs::remove_file(format!("{}{suffix}", catalog.display()));
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn foreign_stamp(root: &Path, heartbeat: i64) {
    let text = serde_json::json!({
        "machine_id": "other-machine",
        "host": "LAPTOP-2",
        "opened": heartbeat,
        "heartbeat": heartbeat,
    });
    fs::write(
        root.join(META_DIR).join(stamp::STAMP_FILE),
        text.to_string(),
    )
    .unwrap();
}

fn item_count(lib: &Library) -> usize {
    lib.catalog().items_count(&ItemFilter::default()).unwrap() as usize
}

/// A library with one cataloged item and a few snapshots (one session that changed
/// something per snapshot).
fn library_with_snapshots(sessions: usize) -> (TempDir, PathBuf) {
    let (dir, mut lib) = library("ttrpg", &[("a.pdf", b"%PDF-1.4 a")]);
    scan(&mut lib);
    drop(lib);
    let root = dir.path().to_owned();
    for n in 0..sessions {
        let mut lib = Library::open(&root).unwrap();
        lib.catalog_mut()
            .node_create("system", None, &format!("S{n}"), "proposed")
            .unwrap();
    }
    (dir, root)
}

#[test]
fn c24_missing_catalog_is_refused_not_recreated() {
    let (_dir, root) = library_with_snapshots(3);
    let before = backup::list(&root).unwrap();
    assert!(before.len() >= 3, "{before:?}");
    remove_catalog(&root);

    let err = Library::open(&root).unwrap_err();
    assert!(matches!(err, Error::CatalogMissing { .. }), "{err}");
    assert!(err.to_string().contains("restore"), "{err}");
    assert!(
        !catalog_path(&root).exists(),
        "opening must not create an empty catalog"
    );
    assert!(
        stamp::read(&root.join(META_DIR)).is_none(),
        "a refused open leaves no stamp"
    );

    // The newest snapshot brings the item back.
    backup::restore(&root, &before[0].id).unwrap();
    let lib = Library::open(&root).unwrap();
    assert_eq!(item_count(&lib), 1);
}

#[test]
fn c24_a_new_catalog_never_prunes_the_old_snapshots() {
    let (_dir, root) = library_with_snapshots(3);
    let old: Vec<String> = backup::list(&root)
        .unwrap()
        .into_iter()
        .map(|b| b.id)
        .collect();
    remove_catalog(&root);
    // On purpose: start over with an empty catalog, and use it for many sessions.
    drop(Library::open_new_catalog(&root, OpenOptions::default()).unwrap());
    for n in 0..8 {
        let mut lib = Library::open(&root).unwrap();
        assert_eq!(item_count(&lib), 0);
        lib.catalog_mut()
            .node_create("system", None, &format!("New{n}"), "proposed")
            .unwrap();
    }
    let now: Vec<String> = backup::list(&root)
        .unwrap()
        .into_iter()
        .map(|b| b.id)
        .collect();
    for id in &old {
        assert!(
            now.contains(id),
            "snapshot {id} of the old catalog was pruned"
        );
    }
    let new_lineage = now.iter().filter(|id| !old.contains(id)).count();
    assert_eq!(new_lineage, backup::DEFAULT_KEEP, "{now:?}");
}

#[test]
fn c25_restore_respects_the_other_computer_stamp() {
    let (_dir, root) = library_with_snapshots(2);
    let snapshot = backup::list(&root).unwrap()[0].id.clone();
    let catalog_before = fs::read(catalog_path(&root)).unwrap();
    foreign_stamp(&root, now() - 30);

    assert!(matches!(
        Library::open(&root),
        Err(Error::OpenElsewhere { .. })
    ));
    let err = backup::restore(&root, &snapshot).unwrap_err();
    assert!(matches!(&err, Error::OpenElsewhere { host, .. } if host == "LAPTOP-2"));
    assert_eq!(fs::read(catalog_path(&root)).unwrap(), catalog_before);
    assert_eq!(
        stamp::read(&root.join(META_DIR)).unwrap().host,
        "LAPTOP-2",
        "the other computer's stamp is untouched"
    );

    // With the override (that computer is off), the restore goes ahead and cleans up
    // after itself.
    let force = OpenOptions { force: true };
    backup::restore_with(&root, &snapshot, force).unwrap();
    assert!(stamp::read(&root.join(META_DIR)).is_none());
    assert!(!root.join(META_DIR).join(backup::RESTORE_MARKER).exists());
    let lib = Library::open(&root).unwrap();
    assert_eq!(item_count(&lib), 1);
}

#[test]
fn c25_interrupted_restore_is_finished_on_open() {
    let (_dir, root) = library_with_snapshots(2);
    let snapshot = backup::list(&root).unwrap()[0].path.clone();
    let meta = root.join(META_DIR);
    // The state after the old catalog was moved aside and before the new one was
    // renamed in: no catalog, a staged copy and the marker.
    let aside = meta.join(backup::BACKUP_DIR).join("replaced-test.sqlite3");
    remove_catalog(&root);
    fs::copy(&snapshot, &aside).unwrap();
    fs::copy(&snapshot, meta.join("catalog.sqlite3.restore.tmp")).unwrap();
    fs::write(
        meta.join(backup::RESTORE_MARKER),
        serde_json::json!({ "aside": aside }).to_string(),
    )
    .unwrap();
    let lib = Library::open(&root).unwrap();
    assert!(lib.warnings().contains(&LibraryWarning::RestoreRecovered));
    assert_eq!(item_count(&lib), 1);
    assert!(!meta.join(backup::RESTORE_MARKER).exists());
}

#[test]
fn c25_snapshot_of_another_library_is_refused() {
    let (_a, root_a) = library_with_snapshots(2);
    let (_b, root_b) = library_with_snapshots(1);
    let foreign = backup::list(&root_a).unwrap()[0].clone();
    let name = foreign.path.file_name().unwrap();
    fs::copy(
        &foreign.path,
        root_b.join(META_DIR).join(backup::BACKUP_DIR).join(name),
    )
    .unwrap();
    assert!(matches!(
        backup::restore(&root_b, &foreign.id),
        Err(Error::WrongCatalog { .. })
    ));
    assert!(Library::open(&root_b).is_ok());
}

#[test]
fn c26_foreign_catalog_is_refused_before_it_is_snapshotted() {
    let (_a, root_a) = library_with_snapshots(1);
    let (_b, root_b) = library_with_snapshots(1);
    let before = backup::list(&root_b).unwrap();
    remove_catalog(&root_b);
    fs::copy(catalog_path(&root_a), catalog_path(&root_b)).unwrap();
    assert!(matches!(
        Library::open(&root_b),
        Err(Error::WrongCatalog { .. })
    ));
    assert_eq!(
        backup::list(&root_b).unwrap(),
        before,
        "a foreign catalog is neither snapshotted nor allowed to evict a snapshot"
    );
}

#[test]
fn c26_failed_snapshot_is_a_warning() {
    let (_dir, root) = library_with_snapshots(1);
    let mut lib = Library::open(&root).unwrap();
    lib.catalog_mut()
        .node_create("system", None, "Changed", "proposed")
        .unwrap();
    drop(lib);
    // A file where the snapshot folder should be: the snapshot cannot be written.
    let backups = root.join(META_DIR).join(backup::BACKUP_DIR);
    fs::remove_dir_all(&backups).unwrap();
    fs::write(&backups, b"not a folder").unwrap();
    let lib = Library::open(&root).unwrap();
    assert!(lib
        .warnings()
        .iter()
        .any(|w| matches!(w, LibraryWarning::SnapshotFailed { .. })));
    assert_eq!(item_count(&lib), 1);
}

#[test]
fn c32_save_config_refuses_an_unparsable_library_toml() {
    let (dir, mut lib) = library("comics", &[]);
    let path = dir.path().join(META_DIR).join("library.toml");
    let edited = format!(
        "{}\n# my look-up\n[providers.my-script]\ncommand = \"x\"\nbroken = [\n",
        fs::read_to_string(&path).unwrap()
    );
    fs::write(&path, &edited).unwrap();
    let mut config = lib.config().clone();
    config.name = "Renamed".into();
    let err = lib.save_config(config).unwrap_err();
    assert!(err.to_string().contains("library.toml"), "{err}");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        edited,
        "nothing was written"
    );
}
