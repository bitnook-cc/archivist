//! Movie and TV libraries end to end: scanned, grouped, named, placed, filed with
//! everything that belongs to them, and settled afterwards.

use archivist_core::{
    analyze::HIGH_CONFIDENCE, catalog::ItemDetail, ItemFilter, Library, NoProgress, PlanScope,
    ThumbSize,
};
use std::{collections::BTreeMap, fs, sync::atomic::AtomicBool};
use tempfile::TempDir;

/// Write each file with its own path as content (every file a different one).
fn library(preset: &str, files: &[(&str, &str)]) -> (TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    for (rel, content) in files {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let content = if content.is_empty() { rel } else { content };
        fs::write(path, content).unwrap();
    }
    let mut library = Library::create(dir.path(), "Videos", preset).unwrap();
    analyze(&mut library);
    (dir, library)
}

fn analyze(library: &mut Library) {
    let cancel = AtomicBool::new(false);
    let report = library.scan(&NoProgress, &cancel).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let report = library.analyze(&NoProgress, &cancel).unwrap();
    assert!(!report.unsettled);
}

fn items(library: &Library) -> Vec<ItemDetail> {
    let page = library
        .catalog()
        .items_query(&ItemFilter::default(), None, 1000)
        .unwrap();
    page.items
        .iter()
        .map(|i| library.catalog().item_get(&i.uid).unwrap().unwrap())
        .collect()
}

fn titles(library: &Library) -> Vec<String> {
    items(library).into_iter().map(|d| d.item.title).collect()
}

/// Accept what is sure, organize, and return where every file went. Then nothing may be
/// left to do, before and after another analysis.
fn organize(library: &mut Library) -> BTreeMap<String, String> {
    library.catalog_mut().accept_all(HIGH_CONFIDENCE).unwrap();
    let plan = library.plan(&PlanScope::All).unwrap();
    assert!(plan.collisions.is_empty(), "{:?}", plan.collisions);
    assert!(plan.skipped.is_empty(), "{:?}", plan.skipped);
    let moves = plan
        .moves
        .iter()
        .map(|m| (m.from.clone(), m.to.clone()))
        .collect();
    let report = library
        .apply(&plan, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let before = titles(library);
    for _ in 0..2 {
        let again = library.plan(&PlanScope::All).unwrap();
        assert!(again.moves.is_empty(), "not settled: {:?}", again.moves);
        analyze(library);
    }
    assert_eq!(titles(library), before);
    moves
}

fn has_tag(library: &Library, item: &ItemDetail, facet: &str, name: &str) -> bool {
    library
        .catalog()
        .item_tags(&item.item.uid)
        .unwrap()
        .iter()
        .any(|t| t.facet == facet && t.name == name)
}

#[test]
fn movies_are_recognized_and_filed_with_what_belongs_to_them() {
    let (_dir, mut library) = library(
        "movies",
        &[
            ("Inception.2010.1080p.BluRay.x264-GRP/inception.mkv", ""),
            ("Inception.2010.1080p.BluRay.x264-GRP/inception.en.srt", ""),
            ("Inception.2010.1080p.BluRay.x264-GRP/poster.jpg", ""),
            ("Inception.2010.1080p.BluRay.x264-GRP/Subs/German.srt", ""),
            ("Inception.2010.1080p.BluRay.x264-GRP/Sample/s.mkv", ""),
            ("Heat (1995)/Heat (1995) - 2160p.mkv", ""),
            ("Heat (1995)/Heat (1995) - 1080p.mkv", ""),
            ("Heat (1995)/Heat (1995) - 1080p.en.srt", ""),
            ("Alien.avi", ""),
            (
                "Alien.nfo",
                "<movie><title>Alien</title><year>1979</year><genre>Horror</genre>\
                 <director>Ridley Scott</director><set><name>Alien Collection</name></set></movie>",
            ),
            ("Rocky II (1979).mkv", ""),
            ("Rocky III (1982).mkv", ""),
            ("Mystery thing.mkv", ""),
        ],
    );
    assert_eq!(
        titles(&library),
        [
            "Alien",
            "Heat",
            "Inception",
            "Mystery thing",
            "Rocky II",
            "Rocky III"
        ]
    );
    let alien = &items(&library)[0];
    assert!(has_tag(&library, alien, "genre", "Horror"));
    assert!(has_tag(&library, alien, "director", "Ridley Scott"));
    assert!(has_tag(&library, alien, "collection", "Alien Collection"));
    assert!(has_tag(&library, &items(&library)[2], "quality", "1080p"));

    let moves = organize(&mut library);
    let want = [
        ("Alien.avi", "Alien (1979)/Alien (1979).avi"),
        ("Alien.nfo", "Alien (1979)/Alien (1979).nfo"),
        (
            "Inception.2010.1080p.BluRay.x264-GRP/Sample/s.mkv",
            "Inception (2010)/Sample/s.mkv",
        ),
        (
            "Inception.2010.1080p.BluRay.x264-GRP/Subs/German.srt",
            "Inception (2010)/Subs/German.srt",
        ),
        (
            "Inception.2010.1080p.BluRay.x264-GRP/inception.en.srt",
            "Inception (2010)/Inception (2010) - 1080p BluRay.en.srt",
        ),
        (
            "Inception.2010.1080p.BluRay.x264-GRP/inception.mkv",
            "Inception (2010)/Inception (2010) - 1080p BluRay.mkv",
        ),
        (
            "Inception.2010.1080p.BluRay.x264-GRP/poster.jpg",
            "Inception (2010)/poster.jpg",
        ),
        ("Rocky II (1979).mkv", "Rocky II (1979)/Rocky II (1979).mkv"),
        (
            "Rocky III (1982).mkv",
            "Rocky III (1982)/Rocky III (1982).mkv",
        ),
    ];
    let want: BTreeMap<String, String> = want
        .into_iter()
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .collect();
    // Heat is in place already; the thing without a year waits for the user.
    assert_eq!(moves, want);
}

#[test]
fn episodes_are_recognized_and_filed_by_show_and_season() {
    let (dir, mut library) = library(
        "tv",
        &[
            ("The Wire/Season 1/The.Wire.S01E01.The.Target.720p.mkv", ""),
            (
                "The Wire/Season 1/The.Wire.S01E01.The.Target.720p.en.srt",
                "",
            ),
            ("The Wire/Season 1/1x02 The Detail.mkv", ""),
            (
                "The Wire/Season 1/1x02 The Detail.nfo",
                "<episodedetails><title>The Detail</title><showtitle>The Wire</showtitle>\
                 <season>1</season><episode>2</episode><aired>2002-06-09</aired>\
                 <genre>Crime</genre></episodedetails>",
            ),
            ("The Wire/Extras/Making of.mkv", ""),
            ("The Wire/poster.jpg", ""),
            ("The Wire/tvshow.nfo", ""),
            ("Firefly.S01E01E02.Serenity.mkv", ""),
            ("Mushishi/Mushishi - 05.mkv", ""),
        ],
    );
    assert_eq!(
        titles(&library),
        [
            "Firefly S01E01-E02 - Serenity",
            "Mushishi S01E05",
            "The Wire - Making of",
            "The Wire S01E01 - The Target",
            "The Wire S01E02 - The Detail",
        ]
    );
    assert!(has_tag(&library, &items(&library)[4], "genre", "Crime"));

    let moves = organize(&mut library);
    let want = [
        (
            "Firefly.S01E01E02.Serenity.mkv",
            "Firefly/Season 01/Firefly - S01E01-E02 - Serenity.mkv",
        ),
        (
            "The Wire/Season 1/1x02 The Detail.mkv",
            "The Wire/Season 01/The Wire - S01E02 - The Detail.mkv",
        ),
        (
            "The Wire/Season 1/1x02 The Detail.nfo",
            "The Wire/Season 01/The Wire - S01E02 - The Detail.nfo",
        ),
        (
            "The Wire/Season 1/The.Wire.S01E01.The.Target.720p.en.srt",
            "The Wire/Season 01/The Wire - S01E01 - The Target - 720p.en.srt",
        ),
        (
            "The Wire/Season 1/The.Wire.S01E01.The.Target.720p.mkv",
            "The Wire/Season 01/The Wire - S01E01 - The Target - 720p.mkv",
        ),
    ];
    let want: BTreeMap<String, String> = want
        .into_iter()
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .collect();
    // The extra is in place; the numbered-through episode waits for the user.
    assert_eq!(moves, want);
    // The show's own art is no item and stays where it is.
    assert!(dir.path().join("The Wire/poster.jpg").is_file());
    assert!(library
        .catalog()
        .location_get("The Wire/poster.jpg")
        .unwrap()
        .is_none());
}

#[test]
fn without_organizing_videos_still_get_their_names() {
    let (_dir, mut library) = library("movies", &[("Heat.1995.1080p.BluRay.x264-GRP.mkv", "")]);
    let mut config = library.config().clone();
    config.organize.enabled = false;
    library.save_config(config).unwrap();
    analyze(&mut library);
    assert_eq!(titles(&library), ["Heat"]);
    assert_eq!(items(&library)[0].item.status, "inbox");
}

#[test]
fn a_picture_beside_a_video_is_its_cover() {
    let (dir, library) = library(
        "movies",
        &[
            ("Heat (1995)/Heat (1995).mkv", ""),
            ("Alien (1979)/Alien (1979).mkv", ""),
        ],
    );
    image::RgbImage::new(40, 60)
        .save(dir.path().join("Heat (1995)/poster.png"))
        .unwrap();
    for (title, has_one) in [("Heat", true), ("Alien", false)] {
        let item = items(&library)
            .into_iter()
            .find(|d| d.item.title == title)
            .unwrap();
        let hash = library.catalog().item_cover_hash(&item.item.uid);
        let thumb = library
            .thumbnail(&hash.unwrap().unwrap(), ThumbSize::Small)
            .unwrap();
        assert_eq!(thumb.is_some(), has_one, "{title}");
    }
}

fn catalog_only(library: &mut Library) {
    let mut config = library.config().clone();
    config.organize.enabled = false;
    library.save_config(config).unwrap();
    analyze(library);
}

#[test]
fn shows_with_counts_and_what_comes_next() {
    const SHOWS: &[(&str, &str)] = &[
        ("The Wire/Season 1/The Wire - S01E02 - The Detail.mkv", ""),
        ("The Wire/Season 1/The Wire - S01E10 - The Cost.mkv", ""),
        ("The Wire/Season 1/The Wire - S01E01 - The Target.mkv", ""),
        ("The Wire/Specials/The Wire - S00E01 - Prequel.mkv", ""),
        ("Fargo/Fargo.S01E01.1080p.WEB.x264-GRP.mkv", ""),
        ("holiday.mp4", ""),
    ];
    // The same shows whether organizing is on or off.
    for organize in [true, false] {
        let (_dir, mut library) = library("tv", SHOWS);
        if !organize {
            catalog_only(&mut library);
        }
        let catalog = library.catalog();
        let shows = catalog.shows().unwrap();
        let names: Vec<_> = shows
            .iter()
            .map(|s| (s.name.as_str(), s.episodes))
            .collect();
        assert_eq!(names, [("Fargo", 1), ("The Wire", 4), ("", 1)]);
        let wire = &shows[1];
        let seasons: Vec<_> = wire
            .seasons
            .iter()
            .map(|s| (s.name.as_str(), s.episodes))
            .collect();
        assert_eq!(seasons, [("Season 01", 3), ("Specials", 1)]);
        assert_eq!(wire.next, None, "not begun");

        let episodes = catalog.show_episodes(&wire.key, None).unwrap();
        let facts: Vec<_> = episodes
            .iter()
            .map(|uid| {
                let detail = catalog.item_get(uid).unwrap().unwrap();
                let f = archivist_core::catalog::shows::facts(&detail, catalog.shelf().unwrap());
                assert_eq!(f["show"], "The Wire");
                format!("{} {} {}", f["season"], f["code"], f["episode_title"])
            })
            .collect();
        assert_eq!(
            facts,
            [
                "Season 01 S01E01 The Target",
                "Season 01 S01E02 The Detail",
                "Season 01 S01E10 The Cost",
                "Specials S00E01 Prequel"
            ]
        );
        catalog.reading_set(&episodes[0], "read").unwrap();
        let wire = &catalog.shows().unwrap()[1];
        let next = wire.next.as_ref().unwrap();
        assert_eq!((wire.watched, next.code.as_deref()), (1, Some("S01E02")));
        assert_eq!(next.title.as_deref(), Some("The Detail"));

        // The whole season at once; a second time changes nothing.
        let season = catalog.show_episodes(&wire.key, Some("Season 01")).unwrap();
        assert_eq!(catalog.reading_set_many(&season, "read").unwrap(), 2);
        assert_eq!(catalog.reading_set_many(&season, "read").unwrap(), 0);
        assert!(catalog.reading_set_many(&season, "seen").is_err());
        assert_eq!(catalog.shows().unwrap()[1].next, None, "no specials");

        let read = ItemFilter {
            show: Some(wire.key.clone()),
            reading: vec!["read".into()],
            ..ItemFilter::default()
        };
        assert_eq!(catalog.items_count(&read).unwrap(), 3);
        let facets = catalog
            .facet_counts(&ItemFilter::default(), Some("status"), 8)
            .unwrap();
        let counts: Vec<_> = facets[0]
            .values
            .iter()
            .map(|v| (v.name.as_str(), v.count))
            .collect();
        assert_eq!(counts, [("unmarked", 3), ("read", 3)]);
    }
}

#[test]
fn movies_sort_by_year_with_organizing_off() {
    use archivist_core::ItemSort;
    let (_dir, mut library) = library(
        "movies",
        &[
            ("Heat (1995)/Heat (1995) - 1080p.mkv", ""),
            ("Dune (2021)/Dune (2021).mkv", ""),
            ("Alien (1979)/Alien (1979).mkv", ""),
            ("Untitled.mkv", ""),
        ],
    );
    catalog_only(&mut library);
    let catalog = library.catalog();
    // One item a page, so that the cursors are used.
    let sorted = |reverse: bool| {
        let filter = ItemFilter {
            sort: ItemSort::Year,
            reverse,
            ..ItemFilter::default()
        };
        let (mut out, mut after) = (Vec::new(), None);
        loop {
            let page = catalog.items_query(&filter, after.as_ref(), 1).unwrap();
            out.extend(page.items.into_iter().map(|i| i.title));
            match page.next {
                Some(next) => after = Some(next),
                None => return out,
            }
        }
    };
    assert_eq!(sorted(false), ["Dune", "Heat", "Alien", "Untitled"]);
    assert_eq!(sorted(true), ["Untitled", "Alien", "Heat", "Dune"]);
    let heat = items(&library)
        .into_iter()
        .find(|d| d.item.title == "Heat")
        .unwrap();
    let facts = archivist_core::catalog::shows::facts(&heat, catalog.shelf().unwrap());
    assert_eq!(
        (facts["quality"].as_str(), facts["year"].as_str()),
        ("1080p", "1995")
    );
}
