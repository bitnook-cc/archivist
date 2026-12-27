//! Tagging many items at once (design §4.2, `archivist_core::bulk`): a selection, a
//! folder, each subfolder by name after review, and folder rules that keep tagging.

use archivist_core::{
    catalog::ItemSummary,
    tags::{GAME_EDITION, GAME_SYSTEM, TYPE},
    FolderTag, ItemFilter, Library, NoProgress,
};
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

fn uid_of(library: &Library, title: &str) -> String {
    let all = query(library, ItemFilter::default());
    all.iter()
        .find(|i| i.title == title)
        .unwrap_or_else(|| panic!("no {title} in {:?}", titles(&all)))
        .uid
        .clone()
}

fn tags_of(library: &Library, title: &str, facet: &str) -> Vec<(String, String)> {
    let uid = uid_of(library, title);
    library
        .catalog()
        .item_get(&uid)
        .unwrap()
        .unwrap()
        .tags
        .into_iter()
        .filter(|t| t.facet == facet)
        .map(|t| (t.name, t.source))
        .collect()
}

fn values(library: &Library, title: &str, facet: &str) -> Vec<String> {
    tags_of(library, title, facet)
        .into_iter()
        .map(|(n, _)| n)
        .collect()
}

/// A library laid out by game system, with a magazine folder and a stray file; not
/// organized, so folders say nothing by themselves.
fn library() -> (TempDir, Library) {
    archivist_core::home::isolate_for_tests();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(
        root,
        "Dungeons and Dragons/5e/Players Handbook.pdf",
        b"%PDF-1.4 phb",
    );
    write(
        root,
        "Dungeons and Dragons/5e/Dungeon Guide.pdf",
        b"%PDF-1.4 dmg",
    );
    write(
        root,
        "Dungeons and Dragons/3.5/Tome of Battle.pdf",
        b"%PDF-1.4 tob",
    );
    write(root, "Mork_Borg/Mork Borg.pdf", b"%PDF-1.4 mb");
    write(root, "Magazines/Knock 1.pdf", b"%PDF-1.4 knock");
    write(root, "Adventure Design.pdf", b"%PDF-1.4 design");
    let mut library = Library::create(root, "RPGs", "ttrpg").unwrap();
    let mut config = library.config().clone();
    config.filing.mode = archivist_core::FilingMode::CatalogOnly;
    library.save_config(config).unwrap();
    analyze(&mut library);
    (dir, library)
}

#[test]
fn nothing_is_guessed_from_folders() {
    let (_dir, library) = library();
    for title in ["Players Handbook", "Mork Borg", "Knock 1"] {
        assert!(values(&library, title, GAME_SYSTEM).is_empty(), "{title}");
        assert!(values(&library, title, GAME_EDITION).is_empty(), "{title}");
    }
}

#[test]
fn folders_are_the_librarys_own_and_filter_the_list() {
    let (_dir, library) = library();
    let folders: Vec<(String, u64)> = library
        .catalog()
        .folders()
        .unwrap()
        .into_iter()
        .map(|f| (f.path, f.items))
        .collect();
    assert_eq!(
        folders,
        [
            ("Dungeons and Dragons".to_owned(), 3),
            ("Dungeons and Dragons/3.5".to_owned(), 1),
            ("Dungeons and Dragons/5e".to_owned(), 2),
            ("Magazines".to_owned(), 1),
            ("Mork_Borg".to_owned(), 1),
        ]
    );
    let under = |folder: &str| {
        titles(&query(
            &library,
            ItemFilter {
                folder: Some(folder.into()),
                ..ItemFilter::default()
            },
        ))
    };
    assert_eq!(
        under("Dungeons and Dragons/5e"),
        ["Dungeon Guide", "Players Handbook"]
    );
    assert_eq!(under("Dungeons and Dragons\\5e\\").len(), 2);
    // A folder whose name starts the same is not inside it.
    assert!(under("Dungeons and Drag").is_empty());
    assert_eq!(under("").len(), 6);
}

#[test]
fn a_selection_is_tagged_and_untagged_as_the_user() {
    let (_dir, mut library) = library();
    let uids = vec![
        uid_of(&library, "Players Handbook"),
        uid_of(&library, "Mork Borg"),
    ];
    let (tag, report) = library.items_tag_add(&uids, GAME_SYSTEM, "OSR").unwrap();
    assert_eq!((report.tagged, report.items), (2, 2));
    assert_eq!(
        tags_of(&library, "Mork Borg", GAME_SYSTEM),
        [("OSR".to_owned(), "user".to_owned())]
    );
    let shared = library.catalog().selection_tags(&uids).unwrap();
    assert!(shared
        .iter()
        .any(|t| t.id == tag.id && t.count == 2 && t.facet == GAME_SYSTEM));

    // One type each: the chosen one replaces any other.
    library.items_tag_add(&uids, TYPE, "Core rules").unwrap();
    library.items_tag_add(&uids, TYPE, "Setting").unwrap();
    assert_eq!(values(&library, "Mork Borg", TYPE), ["Setting"]);
    assert!(library.items_tag_add(&uids, TYPE, "Pamphlet").is_err());

    assert_eq!(library.items_tag_remove(&uids, tag.id).unwrap(), 2);
    assert!(values(&library, "Players Handbook", GAME_SYSTEM).is_empty());
    // Removed stays removed.
    library.tags_refresh().unwrap();
    assert!(values(&library, "Players Handbook", GAME_SYSTEM).is_empty());
}

#[test]
fn tag_by_subfolder_proposes_known_values_and_applies_what_was_reviewed() {
    let (_dir, mut library) = library();
    let proposed = library
        .catalog()
        .subfolder_tags("", GAME_SYSTEM, &library.seed())
        .unwrap();
    let row = |folder: &str| {
        proposed
            .iter()
            .find(|p| p.folder == folder)
            .unwrap_or_else(|| panic!("{folder} in {proposed:?}"))
            .clone()
    };
    // The preset knows "Dungeons and Dragons" as D&D and "Mork_Borg" as Mörk Borg;
    // other names are proposed as they are.
    let dnd = row("Dungeons and Dragons");
    assert_eq!((dnd.value.as_str(), dnd.known, dnd.items), ("D&D", true, 3));
    let mork = row("Mork_Borg");
    assert_eq!((mork.value.as_str(), mork.known), ("Mörk Borg", true));
    let mags = row("Magazines");
    assert_eq!((mags.value.as_str(), mags.known), ("Magazines", false));
    assert_eq!(
        proposed.len(),
        3,
        "only folders directly inside: {proposed:?}"
    );

    // Reviewed: Magazines left out.
    let report = library
        .folders_tag(
            GAME_SYSTEM,
            &[
                FolderTag {
                    folder: "Dungeons and Dragons".into(),
                    value: "D&D".into(),
                },
                FolderTag {
                    folder: "Mork_Borg".into(),
                    value: "Mörk Borg".into(),
                },
            ],
            false,
        )
        .unwrap();
    assert_eq!((report.tagged, report.items, report.rules), (4, 4, 0));
    assert_eq!(
        tags_of(&library, "Tome of Battle", GAME_SYSTEM),
        [("D&D".to_owned(), "user".to_owned())]
    );
    assert_eq!(values(&library, "Mork Borg", GAME_SYSTEM), ["Mörk Borg"]);
    assert!(values(&library, "Knock 1", GAME_SYSTEM).is_empty());

    // Editions under a system folder are named with the system.
    let editions = library
        .catalog()
        .subfolder_tags("Dungeons and Dragons", GAME_EDITION, &library.seed())
        .unwrap();
    let names: Vec<&str> = editions.iter().map(|e| e.value.as_str()).collect();
    assert_eq!(names, ["D&D 3.5", "D&D 5e"]);
}

#[test]
fn folder_rules_tag_files_added_later_and_go_with_or_without_their_tags() {
    let (dir, mut library) = library();
    let report = library
        .folders_tag(
            GAME_SYSTEM,
            &[FolderTag {
                folder: "Dungeons and Dragons".into(),
                value: "D&D".into(),
            }],
            true,
        )
        .unwrap();
    assert_eq!((report.tagged, report.items, report.rules), (3, 3, 1));
    assert_eq!(
        tags_of(&library, "Players Handbook", GAME_SYSTEM),
        [("D&D".to_owned(), "folder".to_owned())]
    );

    // A file added later gets it with the next analysis.
    write(
        dir.path(),
        "Dungeons and Dragons/5e/Monster Book.pdf",
        b"%PDF-1.4 mm",
    );
    analyze(&mut library);
    assert_eq!(values(&library, "Monster Book", GAME_SYSTEM), ["D&D"]);

    // Removed from one item by the user, it stays removed there.
    let phb = uid_of(&library, "Players Handbook");
    let node = library.catalog().tag_rules().unwrap()[0].node;
    library.items_tag_remove(&[phb], node).unwrap();
    library.tags_refresh().unwrap();
    assert!(values(&library, "Players Handbook", GAME_SYSTEM).is_empty());

    let rules = library.catalog().tag_rules().unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(
        (
            rules[0].folder.as_str(),
            rules[0].facet.as_str(),
            rules[0].value.as_str(),
            rules[0].items
        ),
        ("Dungeons and Dragons", GAME_SYSTEM, "D&D", 4)
    );

    // Removing the rule keeping its tags: they become the user's.
    assert_eq!(library.tag_rule_remove(rules[0].id, true).unwrap(), 3);
    assert!(library.catalog().tag_rules().unwrap().is_empty());
    assert_eq!(
        tags_of(&library, "Tome of Battle", GAME_SYSTEM),
        [("D&D".to_owned(), "user".to_owned())]
    );

    // Removing a rule without keeping them takes them away.
    library
        .folders_tag(
            GAME_EDITION,
            &[FolderTag {
                folder: "Dungeons and Dragons/5e".into(),
                value: "D&D 5e".into(),
            }],
            true,
        )
        .unwrap();
    assert_eq!(values(&library, "Dungeon Guide", GAME_EDITION), ["D&D 5e"]);
    let id = library.catalog().tag_rules().unwrap()[0].id;
    library.tag_rule_remove(id, false).unwrap();
    assert!(values(&library, "Dungeon Guide", GAME_EDITION).is_empty());
}

#[test]
fn a_type_rule_beats_what_names_say_but_not_the_user() {
    let (_dir, mut library) = library();
    let design = uid_of(&library, "Knock 1");
    library
        .folders_tag(
            TYPE,
            &[FolderTag {
                folder: "Magazines".into(),
                value: "Magazine".into(),
            }],
            true,
        )
        .unwrap();
    assert_eq!(values(&library, "Knock 1", TYPE), ["Magazine"]);
    library.items_tag_add(&[design], TYPE, "GM advice").unwrap();
    library.tags_refresh().unwrap();
    assert_eq!(values(&library, "Knock 1", TYPE), ["GM advice"]);
}
