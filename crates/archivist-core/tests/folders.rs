//! Libraries with additional folders (`folders.rs`): one catalog over several folders,
//! each organized on its own, and nothing lost while one of them is away.

use archivist_core::{
    catalog::ItemDetail, home, scan::changes::Changes, Error, ItemFilter, Library, NoProgress,
    PlanScope, ScanReport,
};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use tempfile::TempDir;

/// What a movie or episode clearly named in the usual form gets: sure enough for a person to
/// accept in bulk after a look, never "sure" by itself.
const CLEAR_NAME: f64 = 0.79;

fn put(root: &Path, files: &[&str]) {
    for rel in files {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{}/{rel}", root.display())).unwrap();
    }
}

/// A movie library in `Movies`, with a second folder `more/Movies`.
fn two_folders(main: &[&str], more: &[&str]) -> (TempDir, Library, PathBuf) {
    home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let (root, extra) = (dir.path().join("Movies"), dir.path().join("more/Movies"));
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&extra).unwrap();
    put(&root, main);
    put(&extra, more);
    let mut library = Library::create(&root, "Movies", "movies").unwrap();
    assert_eq!(library.folder_add(&extra).unwrap(), "Movies 2");
    scan(&mut library);
    (dir, library, extra)
}

fn scan(library: &mut Library) -> ScanReport {
    let cancel = AtomicBool::new(false);
    let report = library.scan(&NoProgress, &cancel).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    library.analyze(&NoProgress, &cancel).unwrap();
    report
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

fn files(library: &Library, state: &str) -> BTreeSet<String> {
    items(library)
        .iter()
        .flat_map(|d| &d.blobs)
        .flat_map(|b| &b.locations)
        .filter(|l| l.state == state)
        .map(|l| l.path.clone())
        .collect()
}

fn organize(library: &mut Library) -> BTreeSet<String> {
    library.catalog_mut().accept_all(CLEAR_NAME).unwrap();
    let plan = library.plan(&PlanScope::All).unwrap();
    assert!(plan.collisions.is_empty(), "{:?}", plan.collisions);
    let report = library
        .apply(&plan, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    files(library, "present")
}

fn set(paths: &[&str]) -> BTreeSet<String> {
    paths.iter().map(|p| (*p).to_owned()).collect()
}

#[test]
fn one_catalog_over_two_folders() {
    let (_dir, library, extra) = two_folders(
        &["Heat (1995)/Heat (1995) 1080p.mkv"],
        &["Alien.1979.720p.mkv", "Alien.1979.720p.en.srt"],
    );
    assert_eq!(titles(&library), ["Alien", "Heat"]);
    assert_eq!(
        files(&library, "present"),
        set(&[
            "Heat (1995)/Heat (1995) 1080p.mkv",
            "Movies 2:/Alien.1979.720p.mkv",
            "Movies 2:/Alien.1979.720p.en.srt",
        ])
    );
    let folders = library.folders().unwrap();
    assert_eq!(folders.len(), 1);
    assert!(folders[0].available && folders[0].items == 1);
    assert_eq!(folders[0].path.as_deref(), Some(extra.as_path()));
    assert_eq!(
        library
            .roots()
            .abs("Movies 2:/Alien.1979.720p.mkv")
            .unwrap(),
        extra.join("Alien.1979.720p.mkv")
    );
    // Never out of the folder.
    for bad in [
        "Movies 2:/../x.mkv",
        "Other:/x.mkv",
        "Movies 2:/.archivist/x",
    ] {
        assert!(library.roots().abs(bad).is_err(), "{bad}");
    }
}

#[test]
fn organizing_keeps_every_file_in_its_folder_and_undo_brings_it_back() {
    let (_dir, mut library, extra) = two_folders(
        &["Heat.1995.1080p.mkv"],
        &["dl/Alien.1979.720p.mkv", "dl/Alien.1979.720p.en.srt"],
    );
    let before = files(&library, "present");
    let after = organize(&mut library);
    assert!(
        after
            .iter()
            .any(|p| p.starts_with("Movies 2:/Alien (1979)/") && p.ends_with(".mkv")),
        "{after:?}"
    );
    assert!(
        after.iter().any(|p| p.starts_with("Heat (1995)/")),
        "{after:?}"
    );
    assert_eq!(after.len(), 3);
    assert!(extra.join("Alien (1979)").is_dir());
    assert!(!extra.join("dl").exists(), "the emptied folder is gone");
    assert!(library.plan(&PlanScope::All).unwrap().moves.is_empty());
    let report = scan(&mut library);
    assert_eq!((report.added, report.removed, report.renamed), (0, 0, 0));

    let id = library.last_undoable().unwrap().unwrap();
    library
        .undo(&id, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(files(&library, "present"), before);
}

#[test]
fn a_folder_emptied_by_organizing_stays() {
    // Its only file goes away by hand; undoing and organizing must not remove the folder.
    let (_dir, mut library, extra) = two_folders(&[], &["Alien.1979.mkv"]);
    organize(&mut library);
    let id = library.last_undoable().unwrap().unwrap();
    library
        .undo(&id, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(extra.is_dir());
    assert_eq!(fs::read_dir(&extra).unwrap().count(), 1);
}

#[test]
fn a_folder_that_is_away_loses_nothing() {
    let (dir, mut library, extra) = two_folders(&["Heat (1995).mkv"], &["Alien (1979).mkv"]);
    library.catalog_mut().accept_all(CLEAR_NAME).unwrap();
    let away = dir.path().join("unplugged");
    fs::rename(&extra, &away).unwrap();

    let report = scan(&mut library);
    assert_eq!(report.unavailable_folders, ["Movies 2"]);
    assert_eq!((report.removed, report.vanished), (0, 0));
    assert!(files(&library, "missing").is_empty());
    assert!(!library.folders().unwrap()[0].available);
    // Nothing is planned there, and the reason is said.
    let plan = library.plan(&PlanScope::All).unwrap();
    assert!(plan.moves.iter().all(|m| !m.from.starts_with("Movies 2:")));
    assert!(plan
        .skipped
        .iter()
        .any(|s| s.reason == "its folder is not connected"));
    assert!(!extra.exists(), "nothing recreated it");

    // It moved: say where it is now.
    library.folder_locate("Movies 2", &away).unwrap();
    let report = scan(&mut library);
    assert!(report.unavailable_folders.is_empty());
    assert_eq!((report.unchanged, report.added), (2, 0));
    // A file that really is gone is missing again.
    fs::remove_file(away.join("Alien (1979).mkv")).unwrap();
    assert_eq!(scan(&mut library).removed, 1);
}

#[test]
fn a_library_from_another_computer_does_not_say_where_to_look() {
    let (dir, mut library, extra) = two_folders(&["Heat (1995).mkv"], &["Alien (1979).mkv"]);
    let root = library.root().to_owned();
    let toml = fs::read_to_string(root.join(".archivist/library.toml")).unwrap();
    assert!(
        toml.contains("[[folders]]") && toml.contains("Movies 2"),
        "{toml}"
    );
    // Someone else's library.toml with a folder of this computer in it.
    let secret = dir.path().join("Private");
    put(&secret, &["Diary (2020).mkv"]);
    let id = library.config().id.clone();
    drop(library);
    let text = format!(
        "{toml}\n[[folders]]\nname = \"Stolen\"\npath = '{}'\n",
        secret.display()
    );
    fs::write(root.join(".archivist/library.toml"), text).unwrap();
    library = Library::open(&root).unwrap();
    assert_eq!(library.config().id, id);
    let folders = library.folders().unwrap();
    assert_eq!(folders[0].path.as_deref(), Some(extra.as_path()));
    assert_eq!(folders[1].path, None);
    assert_eq!(folders[1].hint, secret.display().to_string());
    assert_eq!(scan(&mut library).unavailable_folders, ["Stolen"]);
    assert_eq!(titles(&library), ["Alien", "Heat"]);
}

#[test]
fn taking_a_folder_out_forgets_its_files_and_leaves_them_on_disk() {
    let (_dir, mut library, extra) = two_folders(
        &["Heat (1995).mkv", "Both (2001).mkv"],
        &["Alien (1979).mkv"],
    );
    // A second copy of a movie that is in the library folder too.
    fs::copy(
        library.root().join("Both (2001).mkv"),
        extra.join("Both (2001).mkv"),
    )
    .unwrap();
    scan(&mut library);
    assert_eq!(titles(&library), ["Alien", "Both", "Heat"]);
    let report = library.folder_remove("Movies 2").unwrap();
    assert_eq!((report.items, report.files), (1, 1));
    assert_eq!(titles(&library), ["Both", "Heat"]);
    assert_eq!(
        files(&library, "present"),
        set(&["Both (2001).mkv", "Heat (1995).mkv"])
    );
    assert!(extra.join("Alien (1979).mkv").is_file());
    assert!(library.config().folders.is_empty());
    let toml = fs::read_to_string(library.root().join(".archivist/library.toml")).unwrap();
    assert!(!toml.contains("[[folders]]"), "{toml}");
    let report = scan(&mut library);
    assert_eq!((report.added, report.removed), (0, 0));
    // It can come back.
    assert_eq!(library.folder_add(&extra).unwrap(), "Movies 2");
    scan(&mut library);
    assert_eq!(titles(&library), ["Alien", "Both", "Heat"]);
}

#[test]
fn folders_never_overlap() {
    let (dir, mut library, extra) = two_folders(&["sub/Heat (1995).mkv"], &["x/Alien (1979).mkv"]);
    let refused = |library: &mut Library, path: &Path| match library.folder_add(path) {
        Err(Error::Conflict(why)) => why,
        other => panic!("{}: {other:?}", path.display()),
    };
    let root = library.root().to_owned();
    assert!(refused(&mut library, &root.join("sub")).contains("in the library already"));
    assert!(refused(&mut library, dir.path()).contains("contains the library folder"));
    assert!(refused(&mut library, &extra).contains("Movies 2"));
    assert!(refused(&mut library, &extra.join("x")).contains("Movies 2"));
    // Another library's folders, both ways.
    let other = dir.path().join("Other");
    fs::create_dir_all(other.join("in")).unwrap();
    let mut second = Library::create(&other, "Other", "movies").unwrap();
    assert!(refused(&mut library, &other.join("in")).contains("belongs to the library"));
    assert!(refused(&mut second, &extra).contains("part of the library"));
    assert!(Library::create(&extra, "Third", "movies").is_err());
    assert!(library.folder_add(&dir.path().join("nowhere")).is_err());
}

#[test]
fn a_show_spread_over_two_folders_is_one_show() {
    home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let (root, extra) = (dir.path().join("TV"), dir.path().join("Archive"));
    put(&root, &["The Wire/Season 02/The Wire S02E01.mkv"]);
    put(
        &extra,
        &[
            "The Wire/Season 01/The Wire S01E01.mkv",
            "The Wire/poster.jpg",
        ],
    );
    let mut library = Library::create(&root, "TV", "tv").unwrap();
    assert_eq!(library.folder_add(&extra).unwrap(), "Archive");
    scan(&mut library);
    let shows = library.catalog().shows().unwrap();
    assert_eq!(shows.len(), 1);
    assert_eq!((shows[0].name.as_str(), shows[0].episodes), ("The Wire", 2));
    assert_eq!(shows[0].seasons.len(), 2);
}

#[test]
fn moves_wait_for_a_folder_that_went_away() {
    let (dir, mut library, extra) = two_folders(&["Heat.1995.mkv"], &["dl/Alien.1979.mkv"]);
    let away = dir.path().join("unplugged");
    let run = AtomicBool::new(false);
    library.catalog_mut().accept_all(CLEAR_NAME).unwrap();
    let plan = library.plan(&PlanScope::All).unwrap();
    assert_eq!(plan.moves.len(), 2);

    // Unplugged between the preview and Organize.
    fs::rename(&extra, &away).unwrap();
    let applied = library.apply(&plan, &NoProgress, &run);
    assert!(!extra.exists(), "nothing recreated it: {applied:?}");
    assert!(away.join("dl/Alien.1979.mkv").is_file());
    fs::rename(&away, &extra).unwrap();
    scan(&mut library);
    assert_eq!(titles(&library), ["Alien", "Heat"]);
    assert!(files(&library, "missing").is_empty());
    let after = organize(&mut library);
    assert!(after
        .iter()
        .any(|p| p.starts_with("Movies 2:/Alien (1979)/")));

    // Unplugged, then Undo; plugged in again, everything is where the catalog says.
    fs::rename(&extra, &away).unwrap();
    let id = library.last_undoable().unwrap().unwrap();
    let undone = library.undo(&id, &NoProgress, &run);
    assert!(!extra.exists(), "nothing recreated it: {undone:?}");
    fs::rename(&away, &extra).unwrap();
    for journal in library.pending_journals().unwrap() {
        library
            .journal_rollback(&journal.id, &NoProgress, &run)
            .unwrap();
    }
    scan(&mut library);
    assert!(files(&library, "missing").is_empty());
    for path in files(&library, "present") {
        assert!(library.roots().abs(&path).unwrap().is_file(), "{path}");
    }
    for report in [applied.unwrap(), undone.unwrap()] {
        assert_eq!(report.failed.len(), 1);
        assert!(
            report.failed[0].1.contains("is not connected"),
            "{report:?}"
        );
    }
}

/// What a watcher's report of `paths` comes to: the first look and one a moment later.
fn settled(library: &Library, paths: &[PathBuf]) -> (bool, bool) {
    let mut changes = Changes::default();
    for path in paths {
        changes.report(path.clone());
    }
    let mut look = || {
        changes
            .settle(library.catalog(), library.roots(), &library.config().scan)
            .unwrap()
    };
    (look(), look())
}

#[test]
fn only_changes_a_scan_would_see_count() {
    let (_dir, mut library, extra) =
        two_folders(&["Heat (1995)/Heat (1995).mkv"], &["Alien (1979).mkv"]);
    let root = library.root().to_owned();
    // The scan itself, a touched folder, Archivist's own files, other kinds of files.
    put(&root, &["notes.xyz", "New/readme.xyz"]);
    fs::write(root.join("empty.mkv"), "").unwrap();
    let nothing = [
        root.clone(),
        root.join("Heat (1995)"),
        root.join("Heat (1995)/Heat (1995).mkv"),
        root.join(".archivist/catalog.db"),
        root.join("notes.xyz"),
        root.join("New"),
        root.join("empty.mkv"),
        root.join("never/was.mkv"),
        extra.join("Alien (1979).mkv"),
        extra.parent().unwrap().join("Outside.mkv"),
    ];
    assert_eq!(settled(&library, &nothing), (false, false));

    // New files, alone or in a folder that arrived whole: once they stay the same.
    put(
        &extra,
        &["Dune (2021).mkv", "Box/Seven (1995)/Seven (1995).mkv"],
    );
    for new in ["Dune (2021).mkv", "Box"] {
        assert_eq!(
            settled(&library, &[extra.join(new)]),
            (false, true),
            "{new}"
        );
    }
    // Still growing: not yet.
    let mut changes = Changes::default();
    changes.report(extra.join("Dune (2021).mkv"));
    for n in 0..3 {
        fs::write(extra.join("Dune (2021).mkv"), "x".repeat(100 + n)).unwrap();
        let (catalog, roots, scan) = (library.catalog(), library.roots(), &library.config().scan);
        assert!(!changes.settle(catalog, roots, scan).unwrap());
        assert!(!changes.is_empty());
    }
    scan(&mut library);
    assert_eq!(settled(&library, &[extra.join("Box")]), (false, false));

    // Changed, deleted, and a deleted folder.
    fs::write(extra.join("Alien (1979).mkv"), "another cut").unwrap();
    assert_eq!(
        settled(&library, &[extra.join("Alien (1979).mkv")]),
        (false, true)
    );
    fs::remove_dir_all(extra.join("Box")).unwrap();
    assert!(settled(&library, &[extra.join("Box")]).0);
    scan(&mut library);
    assert_eq!(settled(&library, &[extra.join("Box")]), (false, false));

    // What Organize did is in the catalog already.
    let before = files(&library, "present");
    let after = organize(&mut library);
    let touched: Vec<PathBuf> = before
        .union(&after)
        .map(|p| library.roots().abs(p).unwrap())
        .collect();
    assert_eq!(settled(&library, &touched), (false, false));
}
