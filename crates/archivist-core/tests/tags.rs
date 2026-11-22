//! Tags grouped by facet (design §4.2): what files say becomes tags with their source,
//! user edits win over re-analysis, tags filter and count, search finds them, and a tag
//! group can be a folder level.

use archivist_core::{plan::PlanScope, ItemFilter, ItemTag, Library, NoProgress, Schema};
use lopdf::{dictionary, Document, Object, Stream};
use std::{fs, io::Write, path::Path, sync::atomic::AtomicBool};
use tempfile::TempDir;

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn zip(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut out);
        let options = zip::write::SimpleFileOptions::default();
        for (name, content) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    out.into_inner()
}

fn cbz(comicinfo: &str, salt: &str) -> Vec<u8> {
    zip(&[("page001.jpg", salt), ("ComicInfo.xml", comicinfo)])
}

fn epub(metadata: &str) -> Vec<u8> {
    let opf = format!(
        r#"<package xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf"><metadata>{metadata}</metadata></package>"#
    );
    zip(&[
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>"#,
        ),
        ("content.opf", &opf),
    ])
}

fn pdf(title: &str, author: &str, keywords: &str) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let content_id = doc.add_object(Stream::new(dictionary! {}, b"BT ET".to_vec()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages_id, "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(
            dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 },
        ),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let info_id = doc.add_object(dictionary! {
        "Title" => Object::string_literal(title),
        "Author" => Object::string_literal(author),
        "Keywords" => Object::string_literal(keywords),
    });
    doc.trailer.set("Info", info_id);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

fn library(kind: &str, files: &[(&str, Vec<u8>)]) -> (TempDir, Library) {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    for (rel, content) in files {
        write(dir.path(), rel, content);
    }
    let mut library = Library::create(dir.path(), "Test", kind).unwrap();
    // PDF details come from the PDF helper (here the fake one).
    library.set_renderer(Some(archivist_core::RenderConfig::new(
        env!("CARGO_BIN_EXE_archivist-fake-render"),
        "pdfium",
    )));
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    analyze(&mut library);
    (dir, library)
}

fn analyze(library: &mut Library) -> archivist_core::AnalyzeReport {
    let report = library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(!report.cancelled);
    report
}

fn uid(library: &Library, file: &str) -> String {
    let page = library
        .catalog()
        .items_query(&ItemFilter::default(), None, 1000)
        .unwrap();
    for item in page.items {
        let detail = library.catalog().item_get(&item.uid).unwrap().unwrap();
        if detail
            .blobs
            .iter()
            .flat_map(|b| &b.locations)
            .any(|l| l.path.ends_with(file))
        {
            return item.uid;
        }
    }
    panic!("no item for {file}");
}

fn tags(library: &Library, uid: &str) -> Vec<ItemTag> {
    library.catalog().item_tags(uid).unwrap()
}

/// `facet:name` of the item's tags.
fn tag_names(library: &Library, uid: &str) -> Vec<String> {
    tags(library, uid)
        .into_iter()
        .map(|t| format!("{}:{}", t.facet, t.name))
        .collect()
}

fn source_of(library: &Library, uid: &str, facet: &str, name: &str) -> String {
    tags(library, uid)
        .into_iter()
        .find(|t| t.facet == facet && t.name == name)
        .unwrap_or_else(|| panic!("no {facet}:{name}"))
        .source
}

fn titles(library: &Library, filter: &ItemFilter) -> Vec<String> {
    let mut out: Vec<String> = library
        .catalog()
        .items_query(filter, None, 1000)
        .unwrap()
        .items
        .into_iter()
        .map(|i| i.title)
        .collect();
    out.sort();
    out
}

const HELLBLAZER: &str = r#"<ComicInfo>
  <Series>Hellblazer</Series><Number>1</Number><Year>1988</Year><Volume>1988</Volume>
  <Publisher>DC Comics</Publisher><Imprint>Vertigo</Imprint>
  <Genre>Horror, sci-fi; Supernatural</Genre>
  <Writer>Jamie Delano</Writer><Penciller>John Ridgway</Penciller><Inker>Alfredo Alcala</Inker>
  <Characters>John Constantine, Chas Chandler</Characters><StoryArc>Hunger</StoryArc>
  <Format>Series</Format><AgeRating>Mature 17+</AgeRating><LanguageISO>en</LanguageISO>
</ComicInfo>"#;

fn comics() -> (TempDir, Library) {
    library(
        "comics",
        &[
            (
                "DC/Hellblazer/Hellblazer 001 (1988).cbz",
                cbz(HELLBLAZER, "h1"),
            ),
            (
                "Image/Saga/Saga v01 [TPB] (2012).cbz",
                zip(&[("page001.jpg", "saga1")]),
            ),
            (
                "Image/Saga/Saga v02 (HC) (2013).cbz",
                zip(&[("page001.jpg", "saga2")]),
            ),
        ],
    )
}

#[test]
fn comicinfo_and_file_names_become_tags_with_their_source() {
    let (_dir, library) = comics();
    let h = uid(&library, "Hellblazer 001 (1988).cbz");
    let names = tag_names(&library, &h);
    for expected in [
        "genre:Horror",
        // "sci-fi" is a known spelling of Science Fiction.
        "genre:Science Fiction",
        "genre:Supernatural",
        "imprint:Vertigo",
        "writer:Jamie Delano",
        "artist:John Ridgway",
        "artist:Alfredo Alcala",
        "story_arc:Hunger",
        "characters:John Constantine",
        "characters:Chas Chandler",
        // ComicInfo's "Series" is a single issue.
        "format:Issue",
        "age_rating:Mature 17+",
        "language:English",
    ] {
        assert!(
            names.contains(&expected.to_owned()),
            "{expected} in {names:?}"
        );
    }
    // The publisher is a folder level in comics: no tag for it.
    assert!(
        !names.iter().any(|n| n.starts_with("publisher:")),
        "{names:?}"
    );
    assert_eq!(source_of(&library, &h, "genre", "Horror"), "comicinfo");
    // Groups come in the preset's order.
    assert!(names[0].starts_with("genre:"), "{names:?}");

    let saga1 = uid(&library, "Saga v01 [TPB] (2012).cbz");
    assert_eq!(tag_names(&library, &saga1), ["format:TPB"]);
    assert_eq!(source_of(&library, &saga1, "format", "TPB"), "filename");
    let saga2 = uid(&library, "Saga v02 (HC) (2013).cbz");
    assert_eq!(tag_names(&library, &saga2), ["format:Hardcover"]);

    // Details: release year and series start year (ComicInfo's <Volume> as a year).
    let detail = library.catalog().item_get(&h).unwrap().unwrap();
    let fields = &detail.suggestion.as_ref().unwrap().fields;
    assert_eq!(fields["year"], 1988);
    assert_eq!(fields["series_year"], 1988);

    // A second analysis changes nothing.
    let mut library = library;
    let report = analyze(&mut library);
    assert_eq!((report.tags.added, report.tags.removed), (0, 0));
}

#[test]
fn epub_subjects_roles_and_pdf_keywords() {
    let (_dir, library) = library(
        "books",
        &[
            (
                "In/Hobbit.epub",
                epub(
                    r##"<dc:title>The Hobbit</dc:title>
                    <dc:creator opf:role="aut">J. R. R. Tolkien</dc:creator>
                    <dc:creator opf:role="ill">Alan Lee</dc:creator>
                    <dc:subject>FICTION / Fantasy / Epic</dc:subject>
                    <dc:subject>Dragons</dc:subject>
                    <dc:language>en-GB</dc:language>"##,
                ),
            ),
            (
                "In/Ghosts.pdf",
                pdf("Ghost Stories", "M. R. James", "horror; Ghosts"),
            ),
        ],
    );
    let hobbit = uid(&library, "Hobbit.epub");
    assert_eq!(
        tag_names(&library, &hobbit),
        ["genre:Fantasy", "language:English", "subjects:Dragons"]
    );
    assert_eq!(source_of(&library, &hobbit, "genre", "Fantasy"), "opf");
    let ghosts = uid(&library, "Ghosts.pdf");
    assert_eq!(
        tag_names(&library, &ghosts),
        ["genre:Horror", "subjects:Ghosts"]
    );
    assert_eq!(
        source_of(&library, &ghosts, "subjects", "Ghosts"),
        "pdfinfo"
    );
}

#[test]
fn user_edits_win_across_reanalysis() {
    let (dir, mut library) = comics();
    let h = uid(&library, "Hellblazer 001 (1988).cbz");
    let horror = tags(&library, &h)
        .into_iter()
        .find(|t| t.name == "Horror")
        .unwrap();
    library
        .catalog_mut()
        .item_tag_remove(&h, horror.id)
        .unwrap();
    let mine = library.item_tag_add(&h, "genre", "noir").unwrap();
    assert_eq!((mine.name.as_str(), mine.source.as_str()), ("Noir", "user"));
    // A file tag the user adds again is theirs now.
    let hunger = library.item_tag_add(&h, "story_arc", "HUNGER").unwrap();
    assert_eq!(
        (hunger.name.as_str(), hunger.source.as_str()),
        ("Hunger", "user")
    );

    // Re-reading the file (new content, same metadata) and analyzing again.
    analyze(&mut library);
    let reextract = cbz(HELLBLAZER, "h1-rescanned");
    write(
        dir.path(),
        "DC/Hellblazer/Hellblazer 001 (1988).cbz",
        &reextract,
    );
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    analyze(&mut library);
    let names = tag_names(&library, &h);
    assert!(!names.contains(&"genre:Horror".to_owned()), "{names:?}");
    assert!(names.contains(&"genre:Noir".to_owned()), "{names:?}");
    assert!(names.contains(&"story_arc:Hunger".to_owned()), "{names:?}");
    assert_eq!(source_of(&library, &h, "story_arc", "Hunger"), "user");
    assert!(library.refresh_suggestions().is_ok());
    library.tags_refresh().unwrap();
    assert!(!tag_names(&library, &h).contains(&"genre:Horror".to_owned()));

    // Adding it back by hand works.
    library.item_tag_add(&h, "genre", "Horror").unwrap();
    assert!(tag_names(&library, &h).contains(&"genre:Horror".to_owned()));
    assert!(library.item_tag_add(&h, "nope", "x").is_err());
    assert!(library.item_tag_add(&h, "genre", "  ").is_err());
}

#[test]
fn tags_filter_count_and_search() {
    let (_dir, mut library) = comics();
    let h = uid(&library, "Hellblazer 001 (1988).cbz");
    let s1 = uid(&library, "Saga v01 [TPB] (2012).cbz");
    let s2 = uid(&library, "Saga v02 (HC) (2013).cbz");
    library
        .item_tag_add(&s1, "genre", "Science Fiction")
        .unwrap();
    library.item_tag_add(&s2, "genre", "Sci-Fi").unwrap();
    library.item_tag_add(&s2, "genre", "Romance").unwrap();
    let id = |uid: &str, name: &str| {
        tags(&library, uid)
            .into_iter()
            .find(|t| t.name == name)
            .unwrap()
            .id
    };
    let (scifi, romance, horror, tpb) = (
        id(&s2, "Science Fiction"),
        id(&s2, "Romance"),
        id(&h, "Horror"),
        id(&s1, "TPB"),
    );
    assert_eq!(
        id(&s1, "Science Fiction"),
        scifi,
        "one value, spelled two ways"
    );
    let filter = |tags: Vec<i64>, decades: Vec<i64>| ItemFilter {
        tags,
        decades,
        ..ItemFilter::default()
    };
    assert_eq!(
        titles(&library, &filter(vec![scifi], vec![])).len(),
        3,
        "Hellblazer says sci-fi too"
    );
    // OR within a group.
    assert_eq!(
        titles(&library, &filter(vec![romance, horror], vec![])).len(),
        2
    );
    // AND across groups.
    assert_eq!(titles(&library, &filter(vec![scifi, tpb], vec![])).len(), 1);
    assert_eq!(
        titles(&library, &filter(vec![romance, tpb], vec![])).len(),
        0
    );
    // Decades come from the release year.
    assert_eq!(titles(&library, &filter(vec![], vec![2010])).len(), 2);
    assert_eq!(titles(&library, &filter(vec![scifi], vec![1980])).len(), 1);

    // Counts: a group ignores its own selection, others narrow it.
    let counts = library
        .catalog()
        .facet_counts(&filter(vec![romance], vec![]), None, 8)
        .unwrap();
    let group = |id: &str| counts.iter().find(|c| c.id == id).unwrap();
    let genre = group("genre");
    let count_of = |name: &str| {
        genre
            .values
            .iter()
            .find(|v| v.name == name)
            .map(|v| v.count)
    };
    assert_eq!(count_of("Science Fiction"), Some(3));
    assert_eq!(count_of("Horror"), Some(1));
    let format = group("format");
    assert_eq!(format.values.len(), 1, "only Saga v02 has Romance");
    assert_eq!(format.values[0].name, "Hardcover");
    let decade = group("decade");
    assert_eq!(decade.values[0].name, "2010s");
    assert_eq!(decade.values[0].decade, Some(2010));
    // A limit keeps the selected values.
    let one = library
        .catalog()
        .facet_counts(&filter(vec![romance], vec![]), Some("genre"), 1)
        .unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].total, 4);
    let names: Vec<&str> = one[0].values.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["Science Fiction", "Romance"]);
    // Groups without values are left out.
    assert!(!counts.iter().any(|c| c.id == "universe"));

    // Search finds tag names and their other spellings.
    for text in ["constantine", "romance", "sci-fi", "vertigo"] {
        let found = titles(
            &library,
            &ItemFilter {
                text: Some(text.into()),
                ..ItemFilter::default()
            },
        );
        assert!(!found.is_empty(), "{text}");
    }
    // A removed tag is no longer found.
    library.catalog_mut().item_tag_remove(&s2, romance).unwrap();
    let found = titles(
        &library,
        &ItemFilter {
            text: Some("romance".into()),
            ..ItemFilter::default()
        },
    );
    assert!(found.is_empty(), "{found:?}");

    // Type-ahead over a group's values.
    let values = library
        .catalog()
        .tag_values("genre", Some("sci"), 10)
        .unwrap();
    assert_eq!(values[0].name, "Science Fiction");
    assert_eq!(values[0].count, 3);
    let values = library
        .catalog()
        .tag_values("genre", Some("fiction"), 10)
        .unwrap();
    assert_eq!(values.len(), 1, "word starts match too");
    assert!(
        library
            .catalog()
            .tag_values("genre", None, 100)
            .unwrap()
            .len()
            >= 4
    );
}

#[test]
fn tag_groups_can_be_added_renamed_merged_and_removed() {
    let (_dir, mut library) = comics();
    let h = uid(&library, "Hellblazer 001 (1988).cbz");
    let facets = library.facets().unwrap();
    let ids: Vec<&str> = facets.iter().map(|f| f.id.as_str()).collect();
    // Publisher is a folder level; Decade is derived and last.
    assert_eq!(
        ids,
        [
            "genre",
            "universe",
            "imprint",
            "writer",
            "artist",
            "story_arc",
            "characters",
            "format",
            "age_rating",
            "language",
            "decade"
        ]
    );
    let genre = &facets[0];
    assert_eq!((genre.values, genre.items), (3, 1));
    assert!(facets.last().unwrap().derived);

    let mood = library.catalog_mut().facet_add("Mood").unwrap();
    assert_eq!(mood.id, "mood");
    assert!(library.catalog_mut().facet_add("mood").is_err());
    let again = library.catalog_mut().facet_add("Mood!").unwrap_err();
    assert!(again.to_string().contains("already"), "{again}");
    library.item_tag_add(&h, "mood", "Bleak").unwrap();
    library.item_tag_add(&h, "mood", "Grim").unwrap();
    library.catalog_mut().facet_rename("mood", "Feel").unwrap();
    assert!(library.facets().unwrap().iter().any(|f| f.label == "Feel"));

    // Merging two values keeps one, and the other name finds it.
    let values = library.catalog().tag_values("mood", None, 10).unwrap();
    let (bleak, grim) = (values[0].id, values[1].id);
    library.catalog_mut().node_merge(&[grim], bleak).unwrap();
    let moods: Vec<String> = tag_names(&library, &h)
        .into_iter()
        .filter(|t| t.starts_with("mood:"))
        .collect();
    assert_eq!(moods, ["mood:Bleak"]);
    let found = titles(
        &library,
        &ItemFilter {
            text: Some("grim".into()),
            ..ItemFilter::default()
        },
    );
    assert_eq!(found.len(), 1);
    let readded = library.item_tag_add(&h, "mood", "grim").unwrap();
    assert_eq!(readded.id, bleak, "the old name is an alias now");

    assert_eq!(library.facet_remove("mood").unwrap(), 1);
    assert!(!tag_names(&library, &h)
        .iter()
        .any(|t| t.starts_with("mood:")));
    assert!(!library.facets().unwrap().iter().any(|f| f.id == "mood"));
    assert!(
        library.facet_remove("publisher").is_err(),
        "a level of places"
    );
    // A removed preset group does not come back when the library is opened again.
    assert_eq!(library.facet_remove("age_rating").unwrap(), 1);
    let root = library.root().to_owned();
    drop(library);
    let library = Library::open(&root).unwrap();
    assert!(!library
        .facets()
        .unwrap()
        .iter()
        .any(|f| f.id == "age_rating"));
}

#[test]
fn a_tag_group_as_a_folder_level() {
    let (dir, mut library) = comics();
    let h = uid(&library, "Hellblazer 001 (1988).cbz");
    let s1 = uid(&library, "Saga v01 [TPB] (2012).cbz");
    library
        .item_tag_add(&h, "universe", "Vertigo Universe")
        .unwrap();
    library.item_tag_add(&h, "universe", "DC Universe").unwrap();
    for (uid, place) in [(&h, ["DC", "Hellblazer"]), (&s1, ["Image", "Saga"])] {
        library
            .item_assign_path(uid, &place, serde_json::Map::new())
            .unwrap();
    }
    let mut config = library.config().clone();
    config.schema = Schema {
        levels: vec!["universe".into(), "publisher".into(), "series".into()],
        tag_levels: vec!["universe".into()],
        item: "volume".into(),
        template: "{universe}/{publisher}/{series}/{file}".into(),
        fallback: "_Unsorted/{original_path}".into(),
    };
    library.save_config(config.clone()).unwrap();
    // Analysis and placing keep working on the places (publisher › series).
    analyze(&mut library);
    assert_eq!(config.schema.node_levels(), ["publisher", "series"]);
    let plan = library.plan(&PlanScope::All).unwrap();
    let to = |uid: &str| -> String {
        plan.moves
            .iter()
            .find(|m| m.item_uid == uid)
            .map(|m| m.to.clone())
            .unwrap_or_else(|| {
                plan.unchanged
                    .iter()
                    .find(|p| p.item_uid == uid)
                    .unwrap()
                    .path
                    .clone()
            })
    };
    // The first universe added is the primary one; without one, the folder is skipped.
    assert_eq!(
        to(&h),
        "Vertigo Universe/DC/Hellblazer/Hellblazer 001 (1988).cbz"
    );
    assert_eq!(to(&s1), "Image/Saga/Saga v01 [TPB] (2012).cbz");
    assert!(
        library.facet_remove("universe").is_err(),
        "used as a folder level"
    );

    // A tag level must be a tag group among the levels.
    let mut bad = config.clone();
    bad.schema.tag_levels = vec!["series".into()];
    assert!(library.save_config(bad).is_err());
    let mut bad = config.clone();
    bad.schema.tag_levels = vec!["genre".into()];
    assert!(library.save_config(bad).is_err(), "not one of the levels");
    let mut bad = config;
    bad.schema.levels = vec!["universe".into()];
    bad.schema.template = "{universe}/{file}".into();
    assert!(library.save_config(bad).is_err(), "needs a level of places");
    // The setting survives a reopen.
    drop(library);
    let library = Library::open(dir.path()).unwrap();
    assert_eq!(library.config().schema.tag_levels, ["universe"]);
    let text = fs::read_to_string(dir.path().join(".archivist/library.toml")).unwrap();
    assert!(text.contains("tag_levels = [\"universe\"]"), "{text}");
}
