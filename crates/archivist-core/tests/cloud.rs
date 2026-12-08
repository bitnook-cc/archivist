//! Downloading online-only files and freeing up space (design §3, `cloud.rs`), with a
//! fake cloud client: online-only files are iCloud stubs, which the scan recognizes on
//! every platform, so the catalog side goes through the real detection path.

use archivist_core::{
    catalog::{CloudFileRow, ItemDetail, ReadingUpdate},
    cloud::{self, testing::FakeCloud, CloudBackend, CloudFile, CloudOptions, LocalState},
    Library, NoProgress,
};
use serde_json::Map;
use std::{fs, path::Path, sync::atomic::AtomicBool, time::Duration};
use tempfile::TempDir;

const SAGA_1: &[u8] = b"%PDF-1.4 saga volume one";
const SAGA_2: &[u8] = b"%PDF-1.4 saga volume two, a little longer";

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
    let library = Library::create(dir.path(), "Test", "comics").unwrap();
    (dir, library)
}

fn scan(library: &mut Library) -> archivist_core::ScanReport {
    let cancel = AtomicBool::new(false);
    let report = library.scan(&NoProgress, &cancel).unwrap();
    library.analyze(&NoProgress, &cancel).unwrap();
    report
}

fn item_at(library: &Library, rel: &str) -> ItemDetail {
    let uid = library
        .catalog()
        .location_get(rel)
        .unwrap()
        .unwrap()
        .item_uid
        .unwrap();
    library.catalog().item_get(&uid).unwrap().unwrap()
}

fn request(root: &Path, rows: &[CloudFileRow]) -> Vec<CloudFile> {
    rows.iter()
        .map(|r| CloudFile {
            item_uid: r.item_uid.clone(),
            rel: r.path.clone(),
            path: root.join(&r.disk_path),
            size: r.size,
        })
        .collect()
}

fn quick() -> CloudOptions {
    CloudOptions {
        poll: Duration::from_millis(5),
        settle: Duration::from_millis(100),
        free_up_wait: Duration::from_secs(2),
    }
}

#[test]
fn download_turns_a_placeholder_item_into_a_normal_one_with_its_decisions() {
    let (dir, mut lib) = library(&[("Image/Saga/Saga v01.pdf", SAGA_1)]);
    let fake = FakeCloud::new();
    // Saga v02 is online-only; the fake cloud has its content.
    write(dir.path(), "Image/Saga/Saga v02.pdf", SAGA_2);
    fake.dehydrate(&dir.path().join("Image/Saga/Saga v02.pdf"))
        .unwrap();
    let report = scan(&mut lib);
    assert_eq!(report.online_only, 1);

    let before = item_at(&lib, "Image/Saga/Saga v02.pdf");
    let uid = before.item.uid.clone();
    assert!(before.item.online_only);
    let leaf = lib
        .item_assign_path(&uid, &["Image", "Saga"], Map::new())
        .unwrap();
    lib.item_tag_add(&uid, "genre", "Space opera").unwrap();
    lib.catalog().reading_set(&uid, "reading").unwrap();

    // The notice's "Download all": every online-only file, with its full size.
    let all = lib.catalog().cloud_files(None).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(
        (all[0].size, all[0].state.as_str()),
        (SAGA_2.len() as u64, "pending")
    );
    assert_eq!(all[0].item_uid, uid);
    // The same through the item.
    assert_eq!(
        lib.catalog()
            .cloud_files(Some(std::slice::from_ref(&uid)))
            .unwrap(),
        all
    );

    let files = request(dir.path(), &all);
    let report = cloud::download(&fake, &files, &|_| {}, &AtomicBool::new(false), quick());
    assert_eq!(report.done, ["Image/Saga/Saga v02.pdf"]);
    assert_eq!(fake.state(&files[0].path), LocalState::Local);

    let report = scan(&mut lib);
    assert_eq!((report.hydrated, report.online_only), (1, 0));
    let after = item_at(&lib, "Image/Saga/Saga v02.pdf");
    assert_eq!(after.item.uid, uid, "same item");
    assert!(!after.item.online_only);
    assert_eq!(after.blobs.len(), 1);
    assert_eq!(
        after.item.path.iter().map(|n| n.id).collect::<Vec<_>>(),
        leaf
    );
    assert_eq!(after.item.reading, "reading");
    assert!(after.tags.iter().any(|t| t.name == "Space opera"));
    assert!(lib.catalog().cloud_files(None).unwrap().is_empty());
}

#[test]
fn free_up_keeps_the_item_its_place_tags_and_progress() {
    let (dir, mut lib) = library(&[
        ("Image/Saga/Saga v01.pdf", SAGA_1),
        ("Image/Saga/Saga v02.pdf", SAGA_2),
    ]);
    scan(&mut lib);
    let item = item_at(&lib, "Image/Saga/Saga v01.pdf");
    let uid = item.item.uid.clone();
    let leaf = lib
        .item_assign_path(&uid, &["Image", "Saga"], Map::new())
        .unwrap();
    lib.item_tag_add(&uid, "genre", "Space opera").unwrap();
    lib.catalog()
        .reading_progress_save(
            &uid,
            &ReadingUpdate {
                position: "4".into(),
                page: Some(4),
                pages: Some(10),
                fraction: 0.4,
                finished: false,
            },
        )
        .unwrap();

    let rows = lib
        .catalog()
        .cloud_files(Some(std::slice::from_ref(&uid)))
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, "present");
    let fake = FakeCloud::new();
    let files = request(dir.path(), &rows);
    let report = cloud::free_up(&fake, &files, &|_| {}, &AtomicBool::new(false), quick());
    assert_eq!(report.done, ["Image/Saga/Saga v01.pdf"]);

    scan(&mut lib);
    let after = item_at(&lib, "Image/Saga/Saga v01.pdf");
    assert_eq!(after.item.uid, uid);
    assert!(after.item.online_only, "nothing of it is on this computer");
    assert_eq!(after.blobs.len(), 1, "its content is still known");
    assert_eq!(
        after.item.path.iter().map(|n| n.id).collect::<Vec<_>>(),
        leaf
    );
    assert_eq!(after.item.reading, "reading");
    assert!(after.tags.iter().any(|t| t.name == "Space opera"));
    let progress = lib.catalog().reading_progress(&uid).unwrap().unwrap();
    assert_eq!(progress.position, "4");
    // The other volume stays as it was.
    assert!(!item_at(&lib, "Image/Saga/Saga v02.pdf").item.online_only);

    // And back: downloading it again brings the same item back.
    let rows = lib.catalog().cloud_files(None).unwrap();
    assert_eq!(rows.len(), 1);
    cloud::download(
        &fake,
        &request(dir.path(), &rows),
        &|_| {},
        &AtomicBool::new(false),
        quick(),
    );
    scan(&mut lib);
    let back = item_at(&lib, "Image/Saga/Saga v01.pdf");
    assert_eq!(back.item.uid, uid);
    assert!(!back.item.online_only);
    assert_eq!(
        fs::read(dir.path().join("Image/Saga/Saga v01.pdf")).unwrap(),
        SAGA_1
    );
}
