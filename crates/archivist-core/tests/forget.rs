//! Forgetting missing files and the items left without one (`Library::forget_missing`).

use archivist_core::{catalog::ItemSummary, ItemFilter, ItemList, Library, NoProgress};
use std::{fs, path::Path, sync::atomic::AtomicBool};
use tempfile::TempDir;

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn scan(library: &mut Library) {
    let cancel = AtomicBool::new(false);
    library.scan(&NoProgress, &cancel).unwrap();
    library.analyze(&NoProgress, &cancel).unwrap();
}

fn items(library: &Library, list: ItemList) -> Vec<ItemSummary> {
    let filter = ItemFilter {
        list,
        ..ItemFilter::default()
    };
    library
        .catalog()
        .items_query(&filter, None, 1000)
        .unwrap()
        .items
}

fn uid(library: &Library, title: &str) -> String {
    items(library, ItemList::All)
        .into_iter()
        .find(|i| i.title.contains(title))
        .unwrap_or_else(|| panic!("no item {title}"))
        .uid
}

#[test]
fn missing_files_are_forgotten_and_empty_items_deleted() {
    archivist_core::home::isolate_for_tests();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(root, "Image/Saga/Saga v01.cbz", b"saga one");
    write(root, "Image/Saga/Saga v02.cbz", b"saga two");
    write(root, "Image/Paper Girls/Paper Girls v01.cbz", b"girls one");
    write(root, "Art/Sketches/1.png", b"sketch one");
    write(root, "Art/Sketches/2.png", b"sketch two");
    let mut library = Library::create(root, "Comics", "comics").unwrap();
    scan(&mut library);
    assert_eq!(items(&library, ItemList::All).len(), 4);
    let sketches = uid(&library, "Sketches");

    fs::remove_file(root.join("Image/Saga/Saga v01.cbz")).unwrap();
    fs::remove_file(root.join("Image/Paper Girls/Paper Girls v01.cbz")).unwrap();
    fs::remove_file(root.join("Art/Sketches/2.png")).unwrap();
    scan(&mut library);
    assert_eq!(items(&library, ItemList::Missing).len(), 3);

    // Only the items asked for.
    let saga = uid(&library, "Saga v01");
    let report = library.forget_missing(Some(&[saga.as_str()])).unwrap();
    assert_eq!((report.items, report.files), (1, 1));
    assert!(library.catalog().item_get(&saga).unwrap().is_none());
    assert_eq!(items(&library, ItemList::Missing).len(), 2);

    // Then all of them: the picture folder keeps the picture that is still there.
    let report = library.forget_missing(None).unwrap();
    assert_eq!((report.items, report.files), (1, 2));
    assert!(items(&library, ItemList::Missing).is_empty());
    let left = library.catalog().item_get(&sketches).unwrap().unwrap();
    let paths: Vec<_> = left
        .blobs
        .iter()
        .flat_map(|b| b.locations.iter().map(|l| l.path.clone()))
        .collect();
    assert_eq!(paths, ["Art/Sketches/1.png"]);
    assert_eq!(
        items(&library, ItemList::All).len(),
        2,
        "Saga v02 and the sketches"
    );

    // Nothing left to forget; a file that comes back is a new item.
    assert_eq!(library.forget_missing(None).unwrap().files, 0);
    write(root, "Image/Saga/Saga v01.cbz", b"saga one");
    scan(&mut library);
    assert_eq!(items(&library, ItemList::All).len(), 3);
}
