//! Item types (design §4.2): a closed list per library, one type per item, hidden types,
//! and maps found by searching for them.

use archivist_core::{catalog::ItemSummary, tags::TYPE, ItemFilter, Library, NoProgress};
use std::{fs, path::Path, sync::atomic::AtomicBool};
use tempfile::TempDir;

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn analyze(library: &mut Library) {
    let cancel = AtomicBool::new(false);
    library.scan(&NoProgress, &cancel).unwrap();
    library.analyze(&NoProgress, &cancel).unwrap();
}

fn query(library: &Library, filter: ItemFilter) -> Vec<ItemSummary> {
    library
        .catalog()
        .items_query(&filter, None, 100)
        .unwrap()
        .items
}

fn titles(items: &[ItemSummary]) -> Vec<String> {
    let mut t: Vec<String> = items.iter().map(|i| i.title.clone()).collect();
    t.sort();
    t
}

fn type_of(library: &Library, uid: &str) -> Option<String> {
    library
        .catalog()
        .item_get(uid)
        .unwrap()
        .unwrap()
        .tags
        .into_iter()
        .find(|t| t.facet == TYPE)
        .map(|t| t.name)
}

fn library() -> (TempDir, Library) {
    archivist_core::home::isolate_for_tests();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(
        root,
        "Adventures/Sea Raid/Sea Raid.pdf",
        b"%PDF-1.4 sea raid",
    );
    write(root, "Adventures/Sea Raid/Maps/ship deck.jpg", b"deck");
    write(root, "Adventures/Sea Raid/Maps/harbor.jpg", b"harbor");
    write(root, "Monsters/Kraken.pdf", b"%PDF-1.4 kraken");
    write(root, "Sounds/storm.mp3", b"storm");
    let mut library = Library::create(root, "RPGs", "ttrpg").unwrap();
    analyze(&mut library);
    (dir, library)
}

#[test]
fn types_come_from_names_and_can_be_hidden_and_searched() {
    let (_dir, library) = library();
    let all = query(&library, ItemFilter::default());
    let uid = |title: &str| {
        all.iter()
            .find(|i| i.title == title)
            .unwrap_or_else(|| panic!("no {title} in {:?}", titles(&all)))
            .uid
            .clone()
    };
    assert_eq!(
        type_of(&library, &uid("Sea Raid Maps")).as_deref(),
        Some("Map")
    );
    assert_eq!(type_of(&library, &uid("storm")).as_deref(), Some("Audio"));
    assert_eq!(type_of(&library, &uid("Kraken")), None);

    // Hidden types are left out of the lists.
    let shown = query(
        &library,
        ItemFilter {
            hide_types: vec!["Map".into()],
            ..ItemFilter::default()
        },
    );
    assert_eq!(titles(&shown), ["Kraken", "Sea Raid", "storm"]);

    // "maps" finds the map by its type (plural), "sea maps" by its title too.
    for text in ["maps", "sea maps", "map"] {
        let found = query(
            &library,
            ItemFilter {
                text: Some(text.into()),
                ..ItemFilter::default()
            },
        );
        assert_eq!(titles(&found), ["Sea Raid Maps"], "{text}");
    }
}

#[test]
fn one_type_per_item_from_the_library_list_only() {
    let (_dir, mut library) = library();
    let kraken = query(
        &library,
        ItemFilter {
            text: Some("Kraken".into()),
            ..ItemFilter::default()
        },
    )[0]
    .uid
    .clone();
    // Not one of the library's types.
    assert!(library.item_tag_add(&kraken, TYPE, "Spaceship").is_err());
    library.item_tag_add(&kraken, TYPE, "Monsters").unwrap();
    assert_eq!(type_of(&library, &kraken).as_deref(), Some("Monster"));
    // Another type replaces it.
    library.item_tag_add(&kraken, TYPE, "Bestiary").unwrap();
    assert_eq!(type_of(&library, &kraken).as_deref(), Some("Bestiary"));
    let types: Vec<_> = library
        .catalog()
        .item_get(&kraken)
        .unwrap()
        .unwrap()
        .tags
        .into_iter()
        .filter(|t| t.facet == TYPE)
        .collect();
    assert_eq!(types.len(), 1);

    // The user's own types are part of the list.
    let mut config = library.config().clone();
    config.types.list.push("Sea chart".into());
    library.save_config(config).unwrap();
    library.item_tag_add(&kraken, TYPE, "sea charts").unwrap();
    assert_eq!(type_of(&library, &kraken).as_deref(), Some("Sea chart"));
}
