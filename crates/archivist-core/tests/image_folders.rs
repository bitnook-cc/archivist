//! A folder of images is one item (design §4, §6): scanned, gathered by analysis,
//! shown with its images, filed as one folder and put back by undo; split-offs and
//! late images follow the usual grouping rules.

use archivist_core::{
    catalog::{ItemDetail, ItemSummary, PAGE_ROLE},
    ItemFilter, Library, NoProgress, PlanScope, SuggestionFilter,
};
use std::{fs, path::Path, sync::atomic::AtomicBool};
use tempfile::TempDir;

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn scan(library: &mut Library) {
    let report = library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

fn analyze(library: &mut Library) -> archivist_core::AnalyzeReport {
    scan(library);
    library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap()
}

fn items(library: &Library) -> Vec<ItemSummary> {
    library
        .catalog()
        .items_query(&ItemFilter::default(), None, 1000)
        .unwrap()
        .items
}

fn detail(library: &Library, uid: &str) -> ItemDetail {
    library.catalog().item_get(uid).unwrap().unwrap()
}

/// The uid of the item holding the file at `rel`.
fn uid_at(library: &Library, rel: &str) -> String {
    library
        .catalog()
        .location_get(rel)
        .unwrap()
        .unwrap_or_else(|| panic!("no location {rel}"))
        .item_uid
        .unwrap()
}

/// `(file name, role)` of an item's files, main first.
fn roles(detail: &ItemDetail) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = detail
        .blobs
        .iter()
        .map(|b| {
            let path = &b.locations[0].path;
            (path.rsplit('/').next().unwrap().to_owned(), b.role.clone())
        })
        .collect();
    out.sort_by_key(|(name, role)| (role != "main", name.clone()));
    out
}

/// A comics library that also scans images (the preset leaves them out).
fn comics() -> (TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in ["010.jpg", "002.jpg", "001.jpg", "Cover.jpg"] {
        let rel = format!("Image/Saga/Saga v01/{name}");
        write(root, &rel, rel.as_bytes());
    }
    write(
        root,
        "Image/Saga/Saga v01/Saga 001.cbz",
        b"not really a cbz",
    );
    write(root, "Image/Saga/Saga v01/Extras/a.png", b"extra a");
    write(root, "Image/Saga/Saga v01/Extras/b.png", b"extra b");
    write(root, "Maps/world.png", b"world");
    let mut library = Library::create(root, "Comics", "comics").unwrap();
    let mut config = library.config().clone();
    config
        .scan
        .extensions
        .extend(["jpg", "png"].map(str::to_owned));
    library.save_config(config).unwrap();
    (dir, library)
}

#[test]
fn a_folder_of_images_is_one_item_filed_as_one_folder() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut library) = comics();
    let root = dir.path().to_owned();
    let report = analyze(&mut library);
    assert_eq!(report.joined, 4, "3 pages + 1 extra image joined");
    // The folder item, its subfolder's item, the comic and the lone map.
    assert_eq!(items(&library).len(), 4);

    let uid = uid_at(&library, "Image/Saga/Saga v01/001.jpg");
    for page in ["002.jpg", "010.jpg", "Cover.jpg"] {
        assert_eq!(
            uid_at(&library, &format!("Image/Saga/Saga v01/{page}")),
            uid
        );
    }
    let item = detail(&library, &uid);
    assert!(item.is_image_folder());
    assert_eq!(item.item.title, "Saga v01");
    assert_eq!(item.item.images, 4);
    assert_eq!(
        roles(&item),
        [
            ("Cover.jpg".into(), "main".into()),
            ("001.jpg".into(), PAGE_ROLE.into()),
            ("002.jpg".into(), PAGE_ROLE.into()),
            ("010.jpg".into(), PAGE_ROLE.into()),
        ]
    );
    let main = item.blobs.iter().find(|b| b.preferred).unwrap();
    assert_eq!(main.role, "main");
    assert_eq!(
        library.catalog().item_cover_hash(&uid).unwrap(),
        Some(main.hash),
        "the cover is the main image"
    );
    // The subfolder is an item of its own; the comic and the lone image stay alone.
    let extras = uid_at(&library, "Image/Saga/Saga v01/Extras/a.png");
    assert_ne!(extras, uid);
    // A generic folder name is told apart by its parent's.
    assert_eq!(detail(&library, &extras).item.title, "Saga v01 Extras");
    let comic = uid_at(&library, "Image/Saga/Saga v01/Saga 001.cbz");
    assert!(!detail(&library, &comic).is_image_folder());
    let map = detail(&library, &uid_at(&library, "Maps/world.png"));
    assert_eq!((map.item.title.as_str(), map.item.images), ("world", 0));

    // The folder is the item's own name: Image › Saga is its place, not Saga v01.
    let suggestion = library
        .catalog()
        .suggestions_list(&SuggestionFilter::default(), None, 100)
        .unwrap()
        .suggestions
        .into_iter()
        .find(|s| s.uid == uid)
        .expect("a suggestion for the folder item");
    let path: Vec<&str> = suggestion.path.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(path, ["Image", "Saga"]);
    assert_eq!(suggestion.fields["volume"], 1);
    assert_eq!(suggestion.fields["title"], "Saga v01");

    // Analysing again changes nothing.
    assert_eq!(analyze(&mut library).joined, 0);
    assert_eq!(uid_at(&library, "Image/Saga/Saga v01/001.jpg"), uid);

    // Filed: every image into one folder named after the item, names kept.
    library
        .item_assign_path(
            &uid,
            &["Image", "Saga"],
            serde_json::json!({"volume": 1})
                .as_object()
                .unwrap()
                .clone(),
        )
        .unwrap();
    // Image/Saga/Saga v01/… is where the template puts them already: nothing moves.
    let plan = library.plan(&PlanScope::Items(vec![uid.clone()])).unwrap();
    assert!(plan.moves.is_empty(), "{:?}", plan.moves);
    assert_eq!(plan.unchanged.len(), 4);

    // Placed elsewhere, the folder moves as a whole and comes back with undo.
    library
        .item_assign_path(
            &uid,
            &["Kleine Presse", "Saga Deluxe"],
            serde_json::json!({"volume": 2})
                .as_object()
                .unwrap()
                .clone(),
        )
        .unwrap();
    let plan = library.plan(&PlanScope::Items(vec![uid.clone()])).unwrap();
    let mut targets: Vec<String> = plan.moves.iter().map(|m| m.to.clone()).collect();
    targets.sort_unstable();
    assert_eq!(
        targets,
        [
            "Kleine Presse/Saga Deluxe/Saga Deluxe v02/001.jpg",
            "Kleine Presse/Saga Deluxe/Saga Deluxe v02/002.jpg",
            "Kleine Presse/Saga Deluxe/Saga Deluxe v02/010.jpg",
            "Kleine Presse/Saga Deluxe/Saga Deluxe v02/Cover.jpg",
        ]
    );
    let report = library
        .apply(&plan, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(report.failed.is_empty(), "{report:?}");
    assert_eq!((report.moved, report.items_filed), (4, 1));
    let filed = root.join("Kleine Presse/Saga Deluxe/Saga Deluxe v02");
    assert!(filed.join("Cover.jpg").is_file() && filed.join("010.jpg").is_file());
    assert!(!root.join("Image/Saga/Saga v01/001.jpg").exists());
    // The comic and the subfolder were not part of it.
    assert!(root.join("Image/Saga/Saga v01/Saga 001.cbz").is_file());
    assert!(root.join("Image/Saga/Saga v01/Extras/a.png").is_file());
    assert!(library
        .plan(&PlanScope::Items(vec![uid.clone()]))
        .unwrap()
        .moves
        .is_empty());

    let id = library.last_undoable().unwrap().unwrap();
    let undo = library
        .undo(&id, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!((undo.restored, undo.items_restored), (4, 1));
    assert!(root.join("Image/Saga/Saga v01/Cover.jpg").is_file());
    assert!(!root.join("Kleine Presse").exists());
    assert_eq!(detail(&library, &uid).item.images, 4);
}

#[test]
fn split_off_images_stay_apart_and_late_images_join_decided_items() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut library) = comics();
    analyze(&mut library);
    let uid = uid_at(&library, "Image/Saga/Saga v01/001.jpg");

    // Split off in review: remembered, the next analysis does not join it again.
    let page = detail(&library, &uid)
        .blobs
        .iter()
        .find(|b| b.locations[0].path.ends_with("010.jpg"))
        .unwrap()
        .hash;
    let split = library.catalog_mut().item_split(&uid, &[page]).unwrap();
    assert_eq!(analyze(&mut library).joined, 0);
    assert_eq!(uid_at(&library, "Image/Saga/Saga v01/010.jpg"), split[0]);
    assert_eq!(detail(&library, &uid).item.images, 3);

    // An accepted folder item takes a late image (added, shown in review), even one
    // that sorts first; it keeps its main image.
    drop(library);
    drop(dir);
    let (_dir, mut library) = comics();
    analyze(&mut library);
    let uid = uid_at(&library, "Image/Saga/Saga v01/001.jpg");
    library.catalog_mut().suggestion_accept(&uid).unwrap();
    write(
        library.root(),
        "Image/Saga/Saga v01/000.jpg",
        b"a late page",
    );
    analyze(&mut library);
    assert_eq!(uid_at(&library, "Image/Saga/Saga v01/000.jpg"), uid);
    let item = detail(&library, &uid);
    assert_eq!(item.item.status, "accepted");
    assert_eq!(roles(&item)[0], ("Cover.jpg".into(), "main".into()));
    assert_eq!(item.item.images, 5);
    let late = library.catalog().attachments_list().unwrap();
    assert_eq!(late.len(), 1);
    assert_eq!(
        (late[0].state.as_str(), late[0].role.as_str()),
        ("added", PAGE_ROLE)
    );

    // Placed by hand (grouped by hand), it is offered one instead.
    library
        .item_assign_path(&uid, &["Image", "Saga"], serde_json::Map::new())
        .unwrap();
    write(
        library.root(),
        "Image/Saga/Saga v01/011.jpg",
        b"another late page",
    );
    analyze(&mut library);
    assert_ne!(uid_at(&library, "Image/Saga/Saga v01/011.jpg"), uid);
    let offered: Vec<_> = library
        .catalog()
        .attachments_list()
        .unwrap()
        .into_iter()
        .filter(|a| a.state == "offered")
        .collect();
    assert_eq!(offered.len(), 1);
    assert_eq!(
        (offered[0].item_uid.as_str(), offered[0].role.as_str()),
        (uid.as_str(), PAGE_ROLE)
    );
}

#[test]
fn ttrpg_folders_of_images_file_into_their_product_folder() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "Downloads/Moebius Art/p2.png", b"two");
    write(root, "Downloads/Moebius Art/p1.png", b"one");
    write(
        root,
        "Downloads/Curse of Strahd/Curse of Strahd.pdf",
        b"%PDF-1.4",
    );
    write(root, "Downloads/Curse of Strahd/Maps/a.png", b"map a");
    write(root, "Downloads/Curse of Strahd/Maps/b.png", b"map b");
    let mut library = Library::create(root, "RPG", "ttrpg").unwrap();
    analyze(&mut library);
    // The maps are an item of their own, a part of the product.
    let product = uid_at(&library, "Downloads/Curse of Strahd/Curse of Strahd.pdf");
    let maps = uid_at(&library, "Downloads/Curse of Strahd/Maps/a.png");
    assert_ne!(maps, product);
    assert_eq!(
        uid_at(&library, "Downloads/Curse of Strahd/Maps/b.png"),
        maps
    );
    let maps = detail(&library, &maps);
    assert!(maps.is_image_folder());
    assert_eq!(maps.item.title, "Curse of Strahd Maps");
    assert_eq!(maps.part_of.map(|p| p.uid), Some(product.clone()));
    assert!(!detail(&library, &product).is_image_folder());

    let uid = uid_at(&library, "Downloads/Moebius Art/p1.png");
    assert_eq!(uid_at(&library, "Downloads/Moebius Art/p2.png"), uid);
    assert_eq!(detail(&library, &uid).item.title, "Moebius Art");
    library
        .item_assign_path(
            &uid,
            &["Mothership", "Art Books", "Moebius Art"],
            serde_json::Map::new(),
        )
        .unwrap();
    let plan = library.plan(&PlanScope::Items(vec![uid])).unwrap();
    let mut targets: Vec<String> = plan.moves.iter().map(|m| m.to.clone()).collect();
    targets.sort_unstable();
    assert_eq!(
        targets,
        [
            "Mothership/Art Books/Moebius Art/p1.png",
            "Mothership/Art Books/Moebius Art/p2.png",
        ]
    );
}
