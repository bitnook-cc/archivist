//! The read-only library handle (`ReadOnlyLibrary`, design §3 and indexing §5.5): it
//! reads while a writer holds the lock and the stamp, writes nothing in the library,
//! refuses what only a writing open may fix, and sees the writer's commits.

use archivist_core::{
    backup, catalog::MIGRATIONS, stamp, ContentHash, Error, ItemFilter, Library, NoProgress,
    ReadOnlyLibrary, META_DIR,
};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::SystemTime,
};
use tempfile::TempDir;

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn library(files: &[(&str, &[u8])]) -> (TempDir, Library) {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    for (rel, content) in files {
        write(dir.path(), rel, content);
    }
    let lib = Library::create(dir.path(), "Test", "ttrpg").unwrap();
    (dir, lib)
}

fn scan(lib: &mut Library) {
    let report = lib.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

fn meta(root: &Path) -> PathBuf {
    root.join(META_DIR)
}

fn catalog_path(root: &Path) -> PathBuf {
    meta(root).join("catalog.sqlite3")
}

/// Contents and modification time of a file, to show it was not touched.
fn fingerprint(path: &Path) -> (Vec<u8>, SystemTime) {
    (
        fs::read(path).unwrap(),
        fs::metadata(path).unwrap().modified().unwrap(),
    )
}

/// Names in `.archivist/`, leaving out SQLite's companions of the catalog, which any
/// reader may create.
fn meta_names(root: &Path) -> BTreeSet<String> {
    fs::read_dir(meta(root))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with("catalog.sqlite3-"))
        .collect()
}

/// Size and modification time only: the held lock file cannot be read on Windows.
fn lock_fingerprint(path: &Path) -> (u64, SystemTime) {
    let meta = fs::metadata(path).unwrap();
    (meta.len(), meta.modified().unwrap())
}

fn items(lib: &ReadOnlyLibrary) -> u64 {
    lib.items_count(&ItemFilter::default()).unwrap()
}

#[test]
fn opens_while_a_writer_holds_the_lock_and_the_stamp() {
    let (dir, mut writer) = library(&[("A.pdf", b"%PDF-1.4 a")]);
    scan(&mut writer);
    let root = dir.path();
    let lock = writer.lock_path().to_owned();
    let stamp_path = meta(root).join(stamp::STAMP_FILE);
    assert!(stamp_path.is_file(), "the writer's stamp is there");
    let before_lock = lock_fingerprint(&lock);
    let before_stamp = fingerprint(&stamp_path);
    let before_names = meta_names(root);
    let snapshots = backup::list(root).unwrap().len();

    let reader = Library::open_read_only(root).unwrap();
    let second = ReadOnlyLibrary::open(root).unwrap();
    assert_eq!(items(&reader), 1);
    assert_eq!(items(&second), 1);
    assert_eq!(reader.id(), writer.config().id);
    assert_eq!(reader.config(), writer.config());
    assert_eq!(reader.root(), root);
    assert_eq!(reader.journal_mode().unwrap(), "wal");
    assert_eq!(reader.location_warning(), writer.location_warning());

    assert_eq!(lock_fingerprint(&lock), before_lock, "lock file untouched");
    assert_eq!(fingerprint(&stamp_path), before_stamp, "stamp untouched");
    assert_eq!(meta_names(root), before_names, "no file added or removed");
    assert_eq!(backup::list(root).unwrap().len(), snapshots, "no snapshot");
    // The writer keeps the library to itself: readers do not weaken the lock.
    assert!(matches!(Library::open(root), Err(Error::Locked(_))));
    drop((reader, second));
    writer.ensure_owner().unwrap();
}

#[test]
fn writes_no_lock_stamp_or_snapshot_of_its_own() {
    let (dir, writer) = library(&[("A.pdf", b"%PDF-1.4 a")]);
    let lock = writer.lock_path().to_owned();
    drop(writer);
    let root = dir.path();
    fs::remove_file(&lock).unwrap();
    assert!(
        !meta(root).join(stamp::STAMP_FILE).exists(),
        "closed cleanly"
    );
    let config = meta(root).join("library.toml");
    let before_config = fingerprint(&config);
    let before_names = meta_names(root);
    let snapshots = backup::list(root).unwrap().len();

    let reader = ReadOnlyLibrary::open(root).unwrap();
    assert_eq!(items(&reader), 0);
    drop(reader);

    assert!(!lock.exists(), "no lock file");
    assert!(!meta(root).join(stamp::STAMP_FILE).exists(), "no stamp");
    assert_eq!(fingerprint(&config), before_config);
    assert_eq!(meta_names(root), before_names);
    assert_eq!(backup::list(root).unwrap().len(), snapshots);
}

#[test]
fn sees_what_the_writer_commits_and_never_blocks_it() {
    let (dir, mut writer) = library(&[("A.pdf", b"%PDF-1.4 a"), ("B.pdf", b"%PDF-1.4 b")]);
    scan(&mut writer);
    let root = dir.path();
    let reader = ReadOnlyLibrary::open(root).unwrap();
    assert_eq!(items(&reader), 2);

    // Mid-read: the first page is read, then the writer commits, then the next query.
    let filter = ItemFilter::default();
    let first = reader.items_query(&filter, None, 1).unwrap();
    assert_eq!(first.items.len(), 1);
    write(root, "C.pdf", b"%PDF-1.4 c");
    scan(&mut writer); // commits while the reader's connection is open
    assert_eq!(items(&reader), 3, "the commit is visible on the next query");
    let rest = reader
        .items_query(&filter, first.next.as_ref(), 10)
        .unwrap();
    assert_eq!(first.items.len() + rest.items.len(), 3);

    // Changing the settings replaces library.toml: nothing the reader holds open.
    let mut config = writer.config().clone();
    config.name = "Renamed".into();
    writer.save_config(config).unwrap();
    assert_eq!(reader.config().name, "Test", "settings as read when opened");
    assert_eq!(
        ReadOnlyLibrary::open(root).unwrap().config().name,
        "Renamed"
    );

    // Lookups by content hash.
    let detail = reader
        .item_get(&rest.items.last().unwrap().uid)
        .unwrap()
        .unwrap();
    let hash = detail.blobs[0].hash;
    assert_eq!(
        reader.item_uid_by_hash(&hash).unwrap().as_deref(),
        Some(detail.item.uid.as_str())
    );
    let locations = reader.locations_by_hash(&hash).unwrap();
    assert_eq!(locations, detail.blobs[0].locations);
    assert_eq!(locations[0].state, "present");
    assert_eq!(reader.resolve_hash(&hash.to_string()[..12]).unwrap(), hash);
    let unknown = ContentHash([7; 32]);
    assert!(matches!(
        reader.locations_by_hash(&unknown),
        Err(Error::HashNotFound(_))
    ));
    assert_eq!(reader.stats().unwrap().items, 3);
}

#[test]
fn a_missing_catalog_is_an_error_and_is_not_created() {
    let (dir, writer) = library(&[]);
    drop(writer);
    let root = dir.path();
    let catalog = catalog_path(root);
    for suffix in ["", "-wal", "-shm"] {
        let _ = fs::remove_file(format!("{}{suffix}", catalog.display()));
    }
    assert!(matches!(
        ReadOnlyLibrary::open(root),
        Err(Error::CatalogMissing { .. })
    ));
    assert!(!catalog.exists());
}

#[test]
fn a_pending_restore_is_left_to_a_writing_open() {
    let (dir, writer) = library(&[]);
    drop(writer);
    let root = dir.path();
    let marker = meta(root).join(backup::RESTORE_MARKER);
    fs::write(&marker, b"{}").unwrap();
    let before = fingerprint(&marker);
    let err = ReadOnlyLibrary::open(root).unwrap_err();
    assert!(matches!(err, Error::RestorePending), "{err:?}");
    assert!(err.to_string().contains("opening the library in the app"));
    assert_eq!(fingerprint(&marker), before);
}

/// Set the catalog's schema version behind the core's back.
fn set_schema_version(root: &Path, version: usize) {
    let conn = rusqlite::Connection::open(catalog_path(root)).unwrap();
    conn.pragma_update(None, "user_version", version).unwrap();
}

fn schema_version(root: &Path) -> usize {
    let conn = rusqlite::Connection::open(catalog_path(root)).unwrap();
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn a_catalog_at_another_schema_version_is_refused_and_not_migrated() {
    let (dir, writer) = library(&[]);
    drop(writer);
    let root = dir.path();
    let latest = MIGRATIONS.len();

    set_schema_version(root, latest - 1);
    let err = ReadOnlyLibrary::open(root).unwrap_err();
    assert!(
        matches!(err, Error::CatalogNeedsUpgrade { found, supported } if found == latest - 1 && supported == latest),
        "{err:?}"
    );
    assert!(err
        .to_string()
        .contains("open this library in the app, or with a writing command, first"));
    assert_eq!(schema_version(root), latest - 1, "not migrated");

    set_schema_version(root, latest + 1);
    assert!(matches!(
        ReadOnlyLibrary::open(root),
        Err(Error::UnsupportedCatalog { .. })
    ));
}

#[test]
fn a_catalog_of_another_library_is_refused() {
    let (dir, writer) = library(&[]);
    drop(writer);
    let root = dir.path();
    let conn = rusqlite::Connection::open(catalog_path(root)).unwrap();
    conn.execute(
        "UPDATE meta SET value = 'someone-else' WHERE key = 'library_id'",
        [],
    )
    .unwrap();
    drop(conn);
    assert!(matches!(
        ReadOnlyLibrary::open(root),
        Err(Error::WrongCatalog { .. })
    ));
}

/// On a network share the catalog uses the rollback journal (no WAL): reading next to
/// the writer still works, and sees its commits. Uses the `C$` admin share of this
/// computer (`\\localhost\C$\…`) and skips where it is not reachable.
#[cfg(windows)]
#[test]
fn reads_on_a_network_share_with_the_rollback_journal() {
    use archivist_core::LocationWarning;
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().canonicalize().unwrap();
    let local = local.to_string_lossy();
    let local = local.strip_prefix(r"\\?\").unwrap_or(&local);
    let Some((drive, rest)) = local.split_once(":\\") else {
        return;
    };
    let unc = PathBuf::from(format!(r"\\localhost\{drive}$\{rest}"));
    if !unc.is_dir() {
        eprintln!("skipped: {} is not reachable", unc.display());
        return;
    }
    write(&unc, "A.pdf", b"%PDF-1.4 a");
    let mut writer = Library::create(&unc, "Test", "ttrpg").unwrap();
    scan(&mut writer);
    assert_eq!(
        writer.location_warning(),
        Some(LocationWarning::NetworkShare)
    );

    let reader = ReadOnlyLibrary::open(&unc).unwrap();
    assert_eq!(
        reader.location_warning(),
        Some(LocationWarning::NetworkShare)
    );
    assert_eq!(reader.journal_mode().unwrap(), "delete");
    assert_eq!(items(&reader), 1);
    write(&unc, "B.pdf", b"%PDF-1.4 b");
    scan(&mut writer);
    assert_eq!(items(&reader), 2);
    drop(reader);
    drop(writer);
}
