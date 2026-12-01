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

fn uid_of(library: &Library, title: &str) -> String {
    let all = query(library, ItemFilter::default());
    all.iter()
        .find(|i| i.title == title)
        .unwrap_or_else(|| panic!("no {title} in {:?}", titles(&all)))
        .uid
        .clone()
}

#[test]
fn core_rules_and_supplements_come_from_names() {
    archivist_core::home::isolate_for_tests();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(root, "Pathfinder/PF2e Core Rulebook.pdf", b"%PDF-1.4 core");
    write(
        root,
        "Pathfinder/Beginner Box/Hero Guide.pdf",
        b"%PDF-1.4 box",
    );
    write(root, "Blades/Deep Cuts - Expansion.pdf", b"%PDF-1.4 cuts");
    write(
        root,
        "Blades/Sourcebooks/Doskvol Streets.pdf",
        b"%PDF-1.4 streets",
    );
    let mut library = Library::create(root, "RPGs", "ttrpg").unwrap();
    analyze(&mut library);
    for (title, ty) in [
        ("PF2e Core Rulebook", "Core rules"),
        ("Hero Guide", "Core rules"),
        ("Deep Cuts - Expansion", "Supplement"),
        ("Doskvol Streets", "Supplement"),
    ] {
        let uid = uid_of(&library, title);
        assert_eq!(type_of(&library, &uid).as_deref(), Some(ty), "{title}");
    }
}

#[test]
fn an_older_librarys_product_types_become_types() {
    archivist_core::home::isolate_for_tests();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(root, "Maps/Harbor.jpg", b"harbor");
    write(root, "Misc/Deck.pdf", b"%PDF-1.4 deck");
    write(root, "Misc/Sheet.pdf", b"%PDF-1.4 sheet");
    let mut library = Library::create(root, "RPGs", "ttrpg").unwrap();
    analyze(&mut library);
    let deck = uid_of(&library, "Deck");
    let sheet = uid_of(&library, "Sheet");
    let harbor = uid_of(&library, "Harbor");
    drop(library);

    // The group as libraries had it before types, with a few tags.
    {
        let conn = rusqlite::Connection::open(root.join(".archivist/catalog.sqlite3")).unwrap();
        conn.execute_batch(
            "INSERT INTO node_types(id, label, parent_type, hierarchical, facet, position)
               VALUES ('product_type', 'Product type', NULL, 0, 1, 5);
             INSERT INTO nodes(type_id, name, sort_name) VALUES ('product_type', 'Maps', 'maps');
             INSERT INTO nodes(type_id, name, sort_name)
               VALUES ('product_type', 'Character Sheet', 'character sheet');
             INSERT INTO nodes(type_id, name, sort_name) VALUES ('product_type', 'Poster', 'poster');",
        )
        .unwrap();
        let tag = |uid: &str, name: &str, source: &str| {
            conn.execute(
                "INSERT INTO item_tags(item_id, node_id, source, state, added)
                 SELECT i.id, n.id, ?3, 'applied', 1 FROM items i, nodes n
                 WHERE i.uid = ?1 AND n.type_id = 'product_type' AND n.name = ?2",
                rusqlite::params![uid, name, source],
            )
            .unwrap();
        };
        tag(&deck, "Maps", "user");
        tag(&sheet, "Character Sheet", "pdfinfo");
        tag(&sheet, "Poster", "pdfinfo");
        // Has its own type already ("Map", from its folder): that one stays.
        tag(&harbor, "Character Sheet", "user");
    }

    let library = Library::open(root).unwrap();
    assert_eq!(type_of(&library, &deck).as_deref(), Some("Map"));
    assert_eq!(
        type_of(&library, &sheet).as_deref(),
        Some("Character sheet")
    );
    assert_eq!(type_of(&library, &harbor).as_deref(), Some("Map"));
    let groups: Vec<String> = library
        .catalog()
        .facets(&[])
        .unwrap()
        .into_iter()
        .map(|f| f.id)
        .collect();
    assert!(!groups.contains(&"product_type".to_owned()), "{groups:?}");
}
