//! Movie and TV libraries end to end: scanned, grouped, named, placed, filed with
//! everything that belongs to them, and settled afterwards.

use archivist_core::{
    catalog::ItemDetail, ItemFilter, Library, NoProgress, PlanScope, ThumbSize, HIGH_CONFIDENCE,
};
use std::{collections::BTreeMap, fs, sync::atomic::AtomicBool};
use tempfile::TempDir;

/// What a movie or episode clearly named in the usual form gets: sure enough for a person to
/// accept in bulk after a look, never "sure" by itself.
const CLEAR_NAME: f64 = 0.79;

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
    library.catalog_mut().accept_all(CLEAR_NAME).unwrap();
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
fn videos_get_their_names_where_files_stay() {
    let (_dir, mut library) = library("movies", &[("Heat.1995.1080p.BluRay.x264-GRP.mkv", "")]);
    let mut config = library.config().clone();
    config.filing.mode = archivist_core::FilingMode::CatalogOnly;
    library.save_config(config).unwrap();
    analyze(&mut library);
    assert_eq!(titles(&library), ["Heat"]);
    assert_eq!(items(&library)[0].item.status, "proposed");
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
    config.filing.mode = archivist_core::FilingMode::CatalogOnly;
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
        ("The Wire/Season 1/Extras/Making of.mkv", ""),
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
        assert_eq!(names, [("Fargo", 1), ("The Wire", 5), ("", 1)]);
        let wire = &shows[1];
        let seasons: Vec<_> = wire
            .seasons
            .iter()
            .map(|s| (s.name.as_str(), s.episodes))
            .collect();
        // Extras are a season of their own, after all others.
        assert_eq!(seasons, [("Season 01", 3), ("Specials", 1), ("Extras", 1)]);
        assert_eq!(wire.next, None, "not begun");

        let episodes = catalog.show_episodes(&wire.key, None).unwrap();
        let facts: Vec<_> = episodes
            .iter()
            .map(|uid| {
                let detail = catalog.item_get(uid).unwrap().unwrap();
                let f = archivist_core::catalog::shows::facts(&detail, catalog.shelf().unwrap());
                assert_eq!(f["show"], "The Wire");
                let code = f.get("code").map_or("-", String::as_str);
                format!("{} {code} {}", f["season"], f["episode_title"])
            })
            .collect();
        assert_eq!(
            facts,
            [
                "Season 01 S01E01 The Target",
                "Season 01 S01E02 The Detail",
                "Season 01 S01E10 The Cost",
                "Specials S00E01 Prequel",
                "Extras - Making of"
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
        assert_eq!(counts, [("unmarked", 4), ("read", 3)]);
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

/// What each item holds: title → its files.
fn contents(library: &Library) -> BTreeMap<String, Vec<String>> {
    items(library)
        .into_iter()
        .map(|i| {
            let mut paths: Vec<String> = i
                .blobs
                .iter()
                .flat_map(|b| b.locations.iter().map(|l| l.path.clone()))
                .collect();
            paths.sort();
            (i.item.title, paths)
        })
        .collect()
}

#[test]
fn a_file_in_many_releases_stays_apart_and_moves_with_each() {
    let ad = "the same advert";
    let (dir, mut library) = library(
        "movies",
        &[
            ("Heat.1995.1080p-X/Heat.1995.1080p-X.mkv", ""),
            ("Heat.1995.1080p-X/www.X.jpg", ad),
            ("Heat.1995.1080p-X/Heat.1995.1080p-X.srt", "words"),
            ("Heat.1995.1080p-X/Subs/English.srt", "words"),
            ("Speed.1994.1080p-X/Speed.1994.1080p-X.mkv", ""),
            ("Speed.1994.1080p-X/www.X.jpg", ad),
        ],
    );
    assert_eq!(titles(&library), ["Heat", "Speed"]);

    // A movie that sorts first brings the same file: no movie swallows another.
    let new = dir.path().join("Alien.1979.1080p-X");
    fs::create_dir(&new).unwrap();
    fs::write(new.join("Alien.1979.1080p-X.mkv"), "alien").unwrap();
    fs::write(new.join("www.X.jpg"), ad).unwrap();
    analyze(&mut library);
    assert_eq!(titles(&library), ["Alien", "Heat", "Speed"]);

    // Its copies are no duplicates, and put no movie in another one's folder.
    let all = items(&library);
    assert!(all.iter().all(|i| !i.item.has_duplicates));
    assert!(library.catalog().duplicates().unwrap().is_empty());
    assert_eq!(library.catalog().stats().unwrap().duplicate_groups, 0);
    let filter = ItemFilter {
        folder: Some("Speed.1994.1080p-X".into()),
        ..ItemFilter::default()
    };
    let page = library.catalog().items_query(&filter, None, 10).unwrap();
    let found: Vec<&str> = page.items.iter().map(|i| i.title.as_str()).collect();
    assert_eq!(found, ["Speed"]);
    assert_eq!(contents(&library)["Speed"].len(), 1);

    // Each movie takes its own copy along, and gets it back.
    let moves = organize(&mut library);
    assert_eq!(
        moves["Speed.1994.1080p-X/www.X.jpg"],
        "Speed (1994)/www.X.jpg"
    );
    assert_eq!(
        moves["Alien.1979.1080p-X/www.X.jpg"],
        "Alien (1979)/www.X.jpg"
    );
    assert!(dir.path().join("Heat (1995)/www.X.jpg").is_file());
    assert!(dir.path().join("Heat (1995)/Subs/English.srt").is_file());
    assert!(!dir.path().join("Heat.1995.1080p-X").exists());
    assert!(!dir.path().join("Speed.1994.1080p-X/www.X.jpg").exists());
    analyze(&mut library);
    assert_eq!(titles(&library), ["Alien", "Heat", "Speed"]);
    assert!(organize(&mut library).is_empty());
}

#[test]
fn a_scan_groups_as_it_goes() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("Audition")).unwrap();
    for name in ["Audition (1999).mkv", "Greek.srt", "shot.jpg"] {
        fs::write(dir.path().join("Audition").join(name), name).unwrap();
    }
    let mut library = Library::create(dir.path(), "Videos", "movies").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert_eq!(titles(&library), ["Audition"]);
    assert_eq!(items(&library)[0].blobs.len(), 3);
}

/// `02.01 - …` is season 2, episode 1. An older version read "episode 2" from every
/// file of the season and joined them; they come apart again, with their subtitles.
#[test]
fn episodes_joined_by_mistake_come_apart() {
    for organizing in [true, false] {
        let files = [
            ("Adventure Time/Season 2/02.01 - The Nightosphere.mp4", ""),
            ("Adventure Time/Season 2/02.02 - The Eyes.en.srt", ""),
            ("Adventure Time/Season 2/02.02 - The Eyes.mp4", ""),
            (
                "Adventure Time/Season 2/02.03 - Loyalty to the King.mp4",
                "",
            ),
        ];
        let (dir, mut library) = library("tv", &files);
        if !organizing {
            catalog_only(&mut library);
        }
        let expected = [
            "Adventure Time S02E01 - The Nightosphere",
            "Adventure Time S02E02 - The Eyes",
            "Adventure Time S02E03 - Loyalty to the King",
        ];
        assert_eq!(titles(&library), expected);
        drop(library);

        let conn =
            rusqlite::Connection::open(dir.path().join(".archivist/catalog.sqlite3")).unwrap();
        conn.execute_batch(
            "UPDATE blobs SET item_id = (SELECT min(id) FROM items),
                 role = CASE WHEN role = 'main' THEN 'alt-format' ELSE role END, preferred = 0;
             UPDATE blobs SET role = 'main', preferred = 1 WHERE hash =
                 (SELECT hash FROM locations WHERE path LIKE '%02.01%');
             DELETE FROM items WHERE id <> (SELECT min(id) FROM items);
             UPDATE items SET title = 'Adventure Time S02E02 - 01 - The Nightosphere';",
        )
        .unwrap();
        drop(conn);

        let mut library = Library::open(dir.path()).unwrap();
        assert_eq!(items(&library).len(), 1);
        analyze(&mut library);
        assert_eq!(titles(&library), expected, "organizing: {organizing}");
        for item in items(&library) {
            let subtitles = usize::from(item.item.title.contains("The Eyes"));
            assert_eq!(item.blobs.len(), 1 + subtitles, "{}", item.item.title);
        }
        analyze(&mut library);
        assert_eq!(titles(&library), expected);
    }
}

/// Without a spelled-out S01E02, files with different titles are never one episode.
#[test]
fn guessed_numbers_never_join_different_titles() {
    let (_dir, library) = library(
        "tv",
        &[
            ("Show/Season 1/03 - One Thing.mkv", ""),
            ("Show/Season 1/03 - Another Thing.mkv", ""),
            ("Show/Season 1/04 - Same.mkv", ""),
            ("Show/Season 1/04 - Same.avi", ""),
            ("Show/Season 1/Show S01E05 - Original Name.mkv", ""),
            ("Show/Season 1/Show S01E05 - Translated Name.mkv", ""),
        ],
    );
    assert_eq!(items(&library).len(), 4, "{:?}", titles(&library));
}

#[test]
fn subtitles_and_artwork_of_shows_find_their_episode() {
    let (_dir, mut library) = library(
        "tv",
        &[
            ("Roots (2016)/Season 1/Roots (2016) - Part 1.mkv", ""),
            ("Roots (2016)/Season 1/Roots (2016) - Part 2.mkv", ""),
            (
                "Roots (2016)/Season 1/subs/Roots (2016) - Part 2_en.srt",
                "two",
            ),
            ("Roots (2016)/Season 1/wallpaper.png", "season"),
            ("Deadwood/Season 1/Deadwood.S01E01.720p.anoXmous_.mp4", ""),
            (
                "Deadwood/Season 1/Deadwood.S01E01.720p.anoXmous_eng.srt",
                "one",
            ),
        ],
    );
    analyze(&mut library);
    assert_eq!(items(&library).len(), 3, "{:?}", titles(&library));
    let filed = organize(&mut library);
    let has = |end: &str| filed.values().any(|to| to.ends_with(end));
    assert!(has("Roots (2016) - S01E02_en.srt"), "{filed:?}");
    assert!(has("Deadwood - S01E01 - 720p_eng.srt"), "{filed:?}");
    // About the season, not the episode: left where it is.
    assert!(
        !has("wallpaper.png") || has("Roots (2016)/Season 1/wallpaper.png"),
        "{filed:?}"
    );
}

#[test]
fn extras_of_two_seasons_with_one_name_are_both_filed() {
    let (_dir, mut library) = library(
        "tv",
        &[
            (
                "Black Books/Series 1/Black Books - S01E01 - Cooking.avi",
                "",
            ),
            ("Black Books/Series 1/Extras/Out-Takes.avi", "first"),
            ("Black Books/Series 2/Extras/Out-Takes.avi", "second"),
        ],
    );
    analyze(&mut library);
    let filed = organize(&mut library);
    for name in ["Season 01 - Out-Takes.avi", "Season 02 - Out-Takes.avi"] {
        let to = format!("Black Books/Extras/{name}");
        assert!(filed.values().any(|t| *t == to), "{to}: {filed:?}");
    }
    // Filed once, they stay.
    analyze(&mut library);
    assert!(organize(&mut library).iter().all(|(from, to)| from == to));
}

#[test]
fn titles_an_earlier_version_read_are_corrected_and_chosen_ones_stay() {
    let (dir, mut library) = library(
        "tv",
        &[
            (
                "Peppa Pig/Season 1/Peppa Pig - S01E01 - Snow SD DVD.mkv",
                "",
            ),
            (
                "Peppa Pig/Season 1/Peppa Pig - S01E02 - Lunch SD DVD.mkv",
                "",
            ),
        ],
    );
    catalog_only(&mut library);
    let good = ["Peppa Pig S01E01 - Snow", "Peppa Pig S01E02 - Lunch"];
    assert_eq!(titles(&library), good);
    let conn = rusqlite::Connection::open(dir.path().join(".archivist/catalog.sqlite3")).unwrap();
    conn.execute_batch(
        r#"UPDATE items SET title = title || ' SD DVD';
           UPDATE items SET title = 'Winter', fields = '{"title":"Winter"}'
           WHERE title LIKE '%Snow%';"#,
    )
    .unwrap();
    let sorted = |library: &Library| {
        let mut titles = titles(library);
        titles.sort();
        titles
    };
    // A scan alone does it.
    let report = library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(sorted(&library), [good[1], "Winter"]);
    analyze(&mut library);
    assert_eq!(sorted(&library), [good[1], "Winter"]);
}

/// However clearly a file is named, that alone is no sure match; what an `.nfo` says is.
#[test]
fn a_name_alone_is_never_sure() {
    let (_dir, mut library) = library(
        "tv",
        &[
            ("Dark/Season 1/Dark - S01E01 - Secrets.mkv", ""),
            ("Dark/Season 1/Dark - S01E02 - Lies.mkv", ""),
            ("The Wire/Season 1/The Wire - S01E01 - The Target.mkv", ""),
        ],
    );
    assert_eq!(
        library.catalog_mut().accept_all(HIGH_CONFIDENCE).unwrap(),
        0
    );
    // Nor once the show is in the library, or another show has a first season too.
    let dark = items(&library).remove(0).item.uid;
    library.catalog_mut().suggestion_accept(&dark).unwrap();
    analyze(&mut library);
    assert_eq!(
        library.catalog_mut().accept_all(HIGH_CONFIDENCE).unwrap(),
        0
    );

    let (_dir, library) = self::library(
        "movies",
        &[
            ("Alien (1979).mkv", ""),
            (
                "Alien (1979).nfo",
                "<movie><title>Alien</title><year>1979</year></movie>",
            ),
            ("Heat (1995).mkv", ""),
        ],
    );
    let status: Vec<_> = items(&library)
        .into_iter()
        .map(|d| (d.item.title, d.item.status))
        .collect();
    assert_eq!(
        status,
        [
            ("Alien".to_owned(), "accepted".to_owned()),
            ("Heat".to_owned(), "proposed".to_owned())
        ]
    );
}
