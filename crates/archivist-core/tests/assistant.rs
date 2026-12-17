//! The assistant's queue (design §7.5): pending items, answers queued in the inbox by a
//! reader and applied by the writer, tags found by search, and forgetting them again.

use archivist_core::{
    assistant::{self, Answer},
    tags::TYPE,
    ItemFilter, Library, NoProgress, ReadOnlyLibrary,
};
use std::{collections::BTreeMap, fs, path::Path, sync::atomic::AtomicBool};
use tempfile::TempDir;

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn search(library: &Library, text: &str) -> Vec<String> {
    let filter = ItemFilter {
        text: Some(text.into()),
        ..ItemFilter::default()
    };
    let mut titles: Vec<String> = library
        .catalog()
        .items_query(&filter, None, 50)
        .unwrap()
        .items
        .into_iter()
        .map(|i| i.title)
        .collect();
    titles.sort();
    titles
}

#[test]
fn answers_go_through_the_inbox_and_tag_items() {
    archivist_core::home::isolate_for_tests();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(
        root,
        "Adventures/Sea Raid/Sea Raid.pdf",
        b"%PDF-1.4 sea raid",
    );
    write(root, "Adventures/Sea Raid/Maps/deck.jpg", b"deck");
    write(root, "Adventures/Sea Raid/Maps/harbor.jpg", b"harbor");
    write(root, "Adventures/Forest Maps/glade.jpg", b"glade");
    write(root, "Adventures/Forest Maps/grove.jpg", b"grove");
    write(root, "Classes/Tidecaller.pdf", b"%PDF-1.4 tidecaller");
    let mut library = Library::create(root, "RPGs", "ttrpg").unwrap();
    let cancel = AtomicBool::new(false);
    library.scan(&NoProgress, &cancel).unwrap();
    library.analyze(&NoProgress, &cancel).unwrap();

    // A reader (the assistant's process) sees the queue while the writer has it open.
    let reader = ReadOnlyLibrary::open(root).unwrap();
    let pending = reader.assistant_pending(10).unwrap();
    let titles: Vec<&str> = pending.iter().map(|p| p.title.as_str()).collect();
    assert_eq!(pending.len(), 4, "{titles:?}");
    let maps = pending.iter().find(|p| p.title == "Sea Raid Maps").unwrap();
    assert_eq!(maps.item_type.as_deref(), Some("Map"));
    assert_eq!(maps.part_of.as_deref(), Some("Sea Raid"));
    assert_eq!(maps.file_count, 2);
    let class = pending.iter().find(|p| p.title == "Tidecaller").unwrap();

    // Wrong answers are refused with what is allowed.
    let bad_type = Answer {
        uid: class.uid.clone(),
        item_type: Some("Spaceship".into()),
        ..Answer::default()
    };
    let err = reader.assistant_check(&bad_type).unwrap_err().to_string();
    assert!(err.contains("Character option"), "{err}");
    let bad_group = Answer {
        uid: class.uid.clone(),
        tags: BTreeMap::from([("moods".into(), vec!["Grim".into()])]),
        ..Answer::default()
    };
    let err = reader.assistant_check(&bad_group).unwrap_err().to_string();
    assert!(err.contains("topics"), "{err}");

    let answer = Answer {
        uid: maps.uid.clone(),
        item_type: Some("Maps".into()),
        tags: BTreeMap::from([(
            "topics".into(),
            vec!["Naval combat".into(), "Ship".into(), "Harbor".into()],
        )]),
        note: Some("Deck plans and a harbor".into()),
        ..Answer::default()
    };
    reader.assistant_check(&answer).unwrap();
    assistant::queue(&reader.meta_dir(), &answer).unwrap();
    let subclass = Answer {
        uid: class.uid.clone(),
        item_type: Some("Subclass".into()),
        tags: BTreeMap::from([("topics".into(), vec!["Sea".into()])]),
        ..Answer::default()
    };
    assistant::queue(&reader.meta_dir(), &subclass).unwrap();
    // Queued answers are not pending any more.
    assert_eq!(reader.assistant_pending(10).unwrap().len(), 2);
    assert_eq!(reader.assistant_progress().unwrap().queued, 2);

    // The writer applies them.
    let report = library.assistant_import().unwrap();
    assert_eq!(report.applied, 2, "{report:?}");
    assert!(report.failed.is_empty());
    let progress = reader.assistant_progress().unwrap();
    assert_eq!((progress.done, progress.queued), (2, 0));
    let detail = library.catalog().item_get(&class.uid).unwrap().unwrap();
    let tags: Vec<(String, String, String)> = detail
        .tags
        .iter()
        .map(|t| (t.facet.clone(), t.name.clone(), t.source.clone()))
        .collect();
    assert!(tags.contains(&(
        TYPE.into(),
        "Character option".into(),
        assistant::SOURCE.into()
    )));

    // "naval combat maps" finds the deck plans, not the forest maps.
    assert_eq!(search(&library, "naval combat maps"), ["Sea Raid Maps"]);
    assert_eq!(search(&library, "maps"), ["Forest Maps", "Sea Raid Maps"]);

    // The vocabulary offered to the assistant includes what it said.
    let vocabulary = reader.assistant_vocabulary(20).unwrap();
    let topics = vocabulary.iter().find(|(id, ..)| id == "topics").unwrap();
    assert!(topics.2.contains(&"Naval combat".to_owned()), "{topics:?}");

    // An answer for an item that is gone fails alone.
    assistant::queue(
        &reader.meta_dir(),
        &Answer {
            uid: "no-such-item".into(),
            ..Answer::default()
        },
    )
    .unwrap();
    let report = library.assistant_import().unwrap();
    assert_eq!((report.applied, report.failed.len()), (0, 1));
    assert!(assistant::queued_uids(&reader.meta_dir()).is_empty());

    // Forgetting the assistant's answers takes its tags away and starts over.
    library.assistant_reset().unwrap();
    assert!(search(&library, "naval").is_empty());
    assert_eq!(reader.assistant_pending(10).unwrap().len(), 4);
}

#[test]
fn reading_needs_permission_and_shows_pictures() {
    archivist_core::home::isolate_for_tests();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let png = |shade: u8| {
        let image = image::RgbImage::from_pixel(1600, 900, image::Rgb([shade, 80, 160]));
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    };
    write(root, "Maps/Ship Deck/deck.png", &png(10));
    write(root, "Maps/Ship Deck/hold.png", &png(200));
    let mut library = Library::create(root, "RPGs", "ttrpg").unwrap();
    let cancel = AtomicBool::new(false);
    library.scan(&NoProgress, &cancel).unwrap();
    library.analyze(&NoProgress, &cancel).unwrap();
    let reader = ReadOnlyLibrary::open(root).unwrap();
    let uid = reader.assistant_pending(5).unwrap()[0].uid.clone();

    let refused = reader
        .assistant_read(&uid, None, assistant::ReadLimits::default())
        .unwrap_err();
    assert!(refused.to_string().contains("isn't allowed"), "{refused}");

    assistant::set_allowed(reader.id(), true).unwrap();
    let content = reader
        .assistant_read(&uid, None, assistant::ReadLimits::default())
        .unwrap();
    assert_eq!(content.images.len(), 2, "{:?}", content.notes);
    let first = image::load_from_memory(&content.images[0]).unwrap();
    assert_eq!((first.width(), first.height()), (1280, 720), "made smaller");
    assistant::set_allowed(reader.id(), false).unwrap();
    assert!(!assistant::allowed(reader.id()));
}

#[test]
fn an_answers_title_and_fields_go_on_the_item_and_come_back_off() {
    archivist_core::home::isolate_for_tests();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(root, "Adventures/sr_final_v3.pdf", b"%PDF-1.4 sea raid");
    let mut library = Library::create(root, "RPGs", "ttrpg").unwrap();
    let cancel = AtomicBool::new(false);
    library.scan(&NoProgress, &cancel).unwrap();
    library.analyze(&NoProgress, &cancel).unwrap();
    let reader = ReadOnlyLibrary::open(root).unwrap();
    let item = reader.assistant_pending(10).unwrap().remove(0);
    let before = library.catalog().item_get(&item.uid).unwrap().unwrap();

    let answer = Answer {
        uid: item.uid.clone(),
        fields: BTreeMap::from([
            ("title".into(), "Sea Raid".into()),
            ("year".into(), "2019".into()),
            ("isbn".into(), " ".into()),
        ]),
        ..Answer::default()
    };
    assistant::queue(&reader.meta_dir(), &answer).unwrap();
    assert_eq!(library.assistant_import().unwrap().applied, 1);

    // Right away: the title, a detail, and search by the new title.
    let detail = library.catalog().item_get(&item.uid).unwrap().unwrap();
    assert_eq!(detail.item.title, "Sea Raid");
    assert_eq!(detail.fields["year"], 2019);
    assert!(
        detail.fields.get("isbn").is_none(),
        "empty values are no values"
    );
    assert_eq!(search(&library, "sea raid"), ["Sea Raid"]);

    // Accepting its suggested place keeps them.
    assert!(detail.suggestion.is_some(), "organizing suggests a place");
    {
        library.catalog_mut().suggestion_accept(&item.uid).unwrap();
        let placed = library.catalog().item_get(&item.uid).unwrap().unwrap();
        assert_eq!(placed.item.title, "Sea Raid");
        assert_eq!(placed.fields["year"], 2019);
    }

    // Forgetting the assistant's answers puts the item back as it was.
    library.assistant_reset().unwrap();
    let after = library.catalog().item_get(&item.uid).unwrap().unwrap();
    assert_eq!(after.item.title, before.item.title);
    assert!(after.fields.get("year").is_none());
}

#[test]
fn an_answers_publisher_and_series_place_the_item() {
    archivist_core::home::isolate_for_tests();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(root, "Downloads/scan_0042.cbz", b"a comic");
    write(root, "Downloads/scan_0043.cbz", b"another comic");
    let mut library = Library::create(root, "Comics", "comics").unwrap();
    let cancel = AtomicBool::new(false);
    library.scan(&NoProgress, &cancel).unwrap();
    library.analyze(&NoProgress, &cancel).unwrap();
    let reader = ReadOnlyLibrary::open(root).unwrap();
    let pending = reader.assistant_pending(10).unwrap();
    let (first, second) = (pending[0].uid.clone(), pending[1].uid.clone());
    let before = library.catalog().item_get(&first).unwrap().unwrap();

    // The user placed the second one; the assistant does not move it.
    library
        .item_assign_path(&second, &["Marvel", "X-Men"], Default::default())
        .unwrap();

    for uid in [&first, &second] {
        let answer = Answer {
            uid: uid.clone(),
            fields: BTreeMap::from([
                ("publisher".into(), "Image".into()),
                ("series".into(), "Saga".into()),
                ("volume".into(), "1".into()),
            ]),
            ..Answer::default()
        };
        assistant::queue(&reader.meta_dir(), &answer).unwrap();
    }
    library.assistant_import().unwrap();

    fn names(library: &Library, uid: &str) -> Vec<String> {
        let detail = library.catalog().item_get(uid).unwrap().unwrap();
        detail.item.path.into_iter().map(|n| n.name).collect()
    }
    let placed = library.catalog().item_get(&first).unwrap().unwrap();
    assert_eq!(placed.item.status, "accepted", "a complete place files it");
    assert!(placed.suggestion.is_none());
    assert_eq!(names(&library, &first), ["Image", "Saga"]);
    assert_eq!(names(&library, &second), ["Marvel", "X-Men"]);

    // Forgetting the assistant's answers takes the place off again.
    library.assistant_reset().unwrap();
    let after = library.catalog().item_get(&first).unwrap().unwrap();
    assert_eq!(after.item.status, before.item.status);
    assert!(!after.item.placed);
    assert_eq!(names(&library, &second), ["Marvel", "X-Men"]);
}

/// Items in a folder left as it is take the assistant's type, tags and fields, but no
/// folder levels: they stay where they are.
#[test]
fn a_kept_folder_takes_no_place_from_an_answer() {
    archivist_core::home::isolate_for_tests();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(root, "Maps/scan_0042.cbz", b"a map");
    let mut library = Library::create(root, "Comics", "comics").unwrap();
    let mut config = library.config().clone();
    config.organize.folders.push(archivist_core::FolderScheme {
        path: "Maps".into(),
        scheme: archivist_core::FolderSchemeKind::Keep,
    });
    library.save_config(config).unwrap();
    let cancel = AtomicBool::new(false);
    library.scan(&NoProgress, &cancel).unwrap();
    library.analyze(&NoProgress, &cancel).unwrap();
    let reader = ReadOnlyLibrary::open(root).unwrap();
    let uid = reader.assistant_pending(10).unwrap()[0].uid.clone();
    let answer = Answer {
        uid: uid.clone(),
        fields: BTreeMap::from([
            ("title".into(), "Harbor".into()),
            ("publisher".into(), "Image".into()),
            ("series".into(), "Saga".into()),
        ]),
        ..Answer::default()
    };
    assistant::queue(&reader.meta_dir(), &answer).unwrap();
    library.assistant_import().unwrap();
    let item = library.catalog().item_get(&uid).unwrap().unwrap();
    assert_eq!(item.item.status, "kept");
    assert!(!item.item.placed, "{:?}", item.item.path);
    assert_eq!(item.item.title, "Harbor");
}
