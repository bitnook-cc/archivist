//! What Organize leaves behind: subtitles are brought to their movie, and folders are
//! cleaned up only when nothing in them can matter.

use archivist_core::{
    leftovers::{Bound, LeftoverFile, LeftoverReport, Leftovers, Preview},
    Library, NoProgress, PlanScope,
};
use std::{fs, path::Path, sync::atomic::AtomicBool};
use tempfile::TempDir;

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn analyze(library: &mut Library) {
    let cancel = AtomicBool::new(false);
    library.scan(&NoProgress, &cancel).unwrap();
    library.analyze(&NoProgress, &cancel).unwrap();
}

fn organize(library: &mut Library) -> Vec<(String, String)> {
    library.catalog_mut().accept_all(0.5).unwrap();
    let plan = library.plan(&PlanScope::All).unwrap();
    assert!(plan.collisions.is_empty(), "{:?}", plan.collisions);
    let report = library
        .apply(&plan, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    analyze(library);
    plan.moves.into_iter().map(|m| (m.from, m.to)).collect()
}

const HEAT: &str = "in/Heat.1995.1080p-GRP";
const ALIEN: &str = "in/Alien.1979.1080p-GRP";

/// Two movies organized out of their folders, then `after` put into the library.
fn organized(after: &[(&str, &str)]) -> (TempDir, Library) {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, &format!("{HEAT}/Heat.1995.1080p-GRP.mkv"), "heat");
    write(root, &format!("{ALIEN}/Alien.1979.1080p-GRP.mkv"), "alien");
    write(root, &format!("{HEAT}/advert.jpg"), "advert");
    // Keeps the folders there: Organize takes away empty ones itself.
    write(root, &format!("{HEAT}/read me.txt"), "note");
    write(root, &format!("{ALIEN}/read me.txt"), "note");
    let mut library = Library::create(root, "Movies", "movies").unwrap();
    analyze(&mut library);
    organize(&mut library);
    for (rel, content) in after {
        write(root, rel, content);
    }
    analyze(&mut library);
    (dir, library)
}

fn clean(
    library: &mut Library,
    found: &Leftovers,
    folders: &[String],
    files: &[String],
) -> LeftoverReport {
    library
        .leftovers_clean(found, folders, files, &|_, _| {}, &AtomicBool::new(false))
        .unwrap()
}

fn paths(found: &Leftovers) -> Vec<(&str, Option<LeftoverFile>)> {
    found
        .folders
        .iter()
        .map(|f| (f.path.as_str(), f.kind()))
        .collect()
}

#[test]
fn subtitles_left_behind_go_to_their_movie() {
    let named = format!("{HEAT}/Heat.1995.1080p-GRP.srt");
    let english = format!("{HEAT}/Subs/2_English.srt");
    let shared = format!("{ALIEN}/Alien.1979.1080p-GRP.srt");
    let korean = format!("{ALIEN}/Alien.1979.1080p-GRP.ko.smi");
    let (dir, mut library) = organized(&[
        (&named, "advert"),
        (&shared, "advert"),
        (&english, "real"),
        (&korean, "korean"),
    ]);
    let mut moves = organize(&mut library);
    moves.sort();
    let to: Vec<&str> = moves.iter().map(|(_, to)| to.as_str()).collect();
    assert_eq!(moves.len(), 4, "{moves:?}");
    let home = |name: &str| {
        let video = walk(dir.path())
            .into_iter()
            .find(|p| p.ends_with(".mkv") && p.contains(name))
            .unwrap();
        video.trim_end_matches(".mkv").to_owned()
    };
    let (heat, alien) = (home("Heat"), home("Alien"));
    let heat_dir = heat.rsplit_once('/').unwrap().0;
    assert_eq!(
        to,
        [
            format!("{alien}.ko.smi"),
            format!("{alien}.srt"),
            format!("{heat}.srt"),
            format!("{heat_dir}/Subs/2_English.srt"),
        ]
    );
    // Nothing is left to do, and nothing moves again.
    assert!(library.plan(&PlanScope::All).unwrap().moves.is_empty());
}

#[test]
fn a_subtitle_left_behind_never_replaces_another() {
    let (dir, mut library) = organized(&[]);
    let video = walk(dir.path())
        .into_iter()
        .find(|p| p.ends_with(".mkv") && p.contains("Heat"))
        .unwrap();
    let there = video.replace(".mkv", ".srt");
    write(dir.path(), &there, "good");
    write(
        dir.path(),
        &format!("{HEAT}/Heat.1995.1080p-GRP.srt"),
        "late",
    );
    analyze(&mut library);
    let moves = organize(&mut library);
    assert_eq!(moves.len(), 1, "{moves:?}");
    assert_eq!(moves[0].1, video.replace(".mkv", ".2.srt"));
    assert_eq!(fs::read(dir.path().join(there)).unwrap(), b"good");
}

fn walk(root: &Path) -> Vec<String> {
    fn go(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.ends_with(".archivist") {
                continue;
            }
            if path.is_dir() {
                go(root, &path, out);
            } else {
                let rel = path.strip_prefix(root).unwrap();
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    go(root, root, &mut out);
    out.sort();
    out
}

#[test]
fn only_folders_without_anything_that_matters_are_leftovers() {
    let (dir, library) = organized(&[
        (&format!("{ALIEN}/advert.jpg"), "advert"),
        // Not emptied by Organize: the user's own.
        ("Notes/ideas.txt", "mine"),
        ("Pictures/advert.jpg", "advert"),
    ]);
    fs::create_dir_all(dir.path().join("Empty/deeper")).unwrap();
    let found = library.leftovers().unwrap();
    // Both folders in `in/` can go, so `in` goes as a whole.
    assert_eq!(
        paths(&found),
        [("Empty", None), ("in", Some(LeftoverFile::Clutter))]
    );
    let alien: Vec<_> = found.folders[1]
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.kind))
        .collect();
    assert!(alien.contains(&("Alien.1979.1080p-GRP/advert.jpg", LeftoverFile::Copy)));
    assert!(found.kept.is_empty(), "{:?}", found.kept);

    // Anything else keeps its folder, whatever it is.
    for (name, content) in [
        ("English.srt", "words"),
        ("Alien.epub", "book"),
        ("photo.jpg", "only one"),
        ("sample.mkv", "video"),
        ("readme", "no type"),
        ("big.txt", &"x".repeat(2 << 20)),
    ] {
        let path = dir.path().join(ALIEN).join(name);
        fs::write(&path, content).unwrap();
        let found = library.leftovers().unwrap();
        assert!(
            paths(&found).iter().all(|(p, _)| *p != "in" && *p != ALIEN),
            "{name}: {found:?}"
        );
        assert_eq!(found.kept.len(), 1, "{name}");
        assert_eq!(found.kept[0].path, ALIEN);
        fs::remove_file(path).unwrap();
    }
}

/// All files that went to the (tests' own) Recycle Bin, by content.
fn binned(content: &str) -> bool {
    fn go(dir: &Path, content: &str) -> bool {
        fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
            let path = e.path();
            if path.is_dir() {
                go(&path, content)
            } else {
                fs::read(&path).is_ok_and(|b| b == content.as_bytes())
            }
        })
    }
    go(&archivist_core::home::dir().unwrap().join("trash"), content)
}

#[test]
fn a_clean_up_goes_to_the_recycle_bin() {
    let (dir, mut library) = organized(&[
        (&format!("{ALIEN}/advert.jpg"), "advert"),
        (&format!("{ALIEN}/unique.txt"), "a note of this test only"),
    ]);
    let found = library.leftovers().unwrap();
    let files = &found.folders[0].files;
    let of = |name: &str| files.iter().find(|f| f.path.ends_with(name)).unwrap();
    // What the user is shown: where the other copy is, and which notes are the same.
    let copy = of("advert.jpg").copy_of.clone().unwrap();
    assert_eq!(fs::read(dir.path().join(copy)).unwrap(), b"advert");
    let notes: Vec<_> = files
        .iter()
        .filter(|f| f.path.contains("read me"))
        .collect();
    assert_eq!(notes.len(), 2);
    assert!(notes[0].hash.is_some() && notes[0].hash == notes[1].hash);
    assert_ne!(notes[0].hash, of("unique.txt").hash);

    // Stopped at once: nothing goes.
    let stop = AtomicBool::new(true);
    let report = library
        .leftovers_clean(&found, &["in".to_owned()], &[], &|_, _| {}, &stop)
        .unwrap();
    assert!(report.stopped && report.folders == 0, "{report:?}");
    assert!(dir.path().join(ALIEN).exists());

    // Changed while others were on their way: it stays.
    let late = dir.path().join(ALIEN).join("late.txt");
    let report = library
        .leftovers_clean(
            &found,
            &["in".to_owned()],
            &[],
            &|_, _| fs::write(&late, "late").unwrap(),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!((report.folders, report.skipped.len()), (0, 1), "{report:?}");
    fs::remove_file(&late).unwrap();

    let report = clean(&mut library, &found, &["in".to_owned()], &[]);
    assert_eq!((report.folders, report.skipped.len()), (1, 0), "{report:?}");
    assert!(!dir.path().join("in").exists());
    assert!(binned("a note of this test only"));
    assert_eq!(library.leftovers().unwrap(), Leftovers::default());
    analyze(&mut library);
    assert!(library.plan(&PlanScope::All).unwrap().moves.is_empty());
}

#[test]
fn single_files_go_only_when_picked_and_free() {
    let song = format!("{ALIEN}/theme.m4a");
    let other = format!("{ALIEN}/other.m4a");
    let (dir, mut library) = organized(&[(&song, "theme of this test"), (&other, "other")]);
    let found = library.leftovers().unwrap();
    assert_eq!(found.kept.len(), 1, "{found:?}");
    assert!(found.kept[0].files.iter().all(|f| f.bound.is_none()));

    // Nothing that was not shown there goes, whatever is asked for.
    let film = walk(dir.path())
        .into_iter()
        .find(|p| p.contains("Heat") && p.ends_with(".mkv"))
        .unwrap();
    let asked = [song.clone(), film.clone()];
    let report = clean(&mut library, &found, &[], &asked);
    assert_eq!((report.folders, report.files), (0, 1), "{report:?}");
    assert!(!dir.path().join(&song).exists());
    assert!(binned("theme of this test"));
    assert!(dir.path().join(&film).exists() && dir.path().join(&other).exists());

    // Nor does an item's own file.
    let mut shown = library.leftovers().unwrap();
    shown.kept[0].files[0].bound = Some(Bound::Item);
    let report = clean(&mut library, &shown, &[], std::slice::from_ref(&other));
    assert_eq!(report.files, 0, "{report:?}");

    // Changed since: stays.
    let found = library.leftovers().unwrap();
    fs::write(dir.path().join(&other), "longer now").unwrap();
    let report = clean(&mut library, &found, &[], std::slice::from_ref(&other));
    assert_eq!((report.files, report.skipped.len()), (0, 1), "{report:?}");
    assert!(dir.path().join(other).exists());
}

#[test]
fn files_can_be_looked_at() {
    let (dir, library) = organized(&[]);
    let show = |name: &str, bytes: &[u8]| {
        let rel = format!("{ALIEN}/{name}");
        fs::write(dir.path().join(&rel), bytes).unwrap();
        library.leftovers_preview(&rel)
    };
    let text = |text: &str, cut| Preview::Text {
        text: text.into(),
        cut,
    };
    assert_eq!(show("a.txt", "née".as_bytes()), text("née", false));
    assert_eq!(show("b.txt", b"n\xe9e"), text("née", false));
    assert_eq!(show("c.txt", b"\xff\xfeh\0i\0"), text("hi", false));
    assert_eq!(show("d.exe", b"MZ\0\0"), Preview::None);
    assert_eq!(show("e.jpg", b"no image"), Preview::None);
    let long = "x".repeat(70_000);
    assert_eq!(show("f.txt", long.as_bytes()), text(&long[..65536], true));
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(4, 4)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let Preview::Image { url } = show("g.png", png.get_ref()) else {
        panic!("no image");
    };
    assert!(url.starts_with("data:image/jpeg;base64,/9j/"));
    assert_eq!(library.leftovers_preview("../outside.txt"), Preview::None);
}

#[test]
fn what_changed_since_the_user_looked_stays() {
    let (dir, mut library) = organized(&[(&format!("{ALIEN}/advert.jpg"), "advert")]);
    let found = library.leftovers().unwrap();
    let chosen = vec!["in".to_owned()];

    let new = dir.path().join(HEAT).join("new.txt");
    fs::write(&new, "new").unwrap();
    let report = clean(&mut library, &found, &chosen, &[]);
    assert_eq!((report.folders, report.skipped.len()), (0, 1), "{report:?}");
    fs::remove_file(new).unwrap();

    // The copy that would stay is another file now, though it looks the same.
    let kept = walk(dir.path())
        .into_iter()
        .find(|p| p.ends_with("advert.jpg") && !p.starts_with("in/"))
        .unwrap();
    let kept = dir.path().join(kept);
    let time = fs::metadata(&kept).unwrap().modified().unwrap();
    fs::write(&kept, "advenT").unwrap();
    let file = fs::File::options().write(true).open(&kept).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    let report = clean(&mut library, &found, &chosen, &[]);
    assert_eq!((report.folders, report.skipped.len()), (0, 1), "{report:?}");
    assert!(dir.path().join(ALIEN).join("advert.jpg").exists());
}

/// Two emptied folders with the same picture never vouch for each other.
#[test]
fn a_copy_that_goes_too_is_no_copy() {
    let (dir, mut library) = organized(&[]);
    let homes: Vec<String> = walk(dir.path())
        .into_iter()
        .filter(|p| p.ends_with(".mkv"))
        .map(|p| p.rsplit_once('/').unwrap().0.to_owned())
        .collect();
    // `Subs` beside each movie, once with a subtitle Organize then takes elsewhere.
    for home in &homes {
        write(dir.path(), &format!("{home}/Subs/logo.jpg"), "logo");
    }
    analyze(&mut library);
    let found = library.leftovers().unwrap();
    let all: Vec<String> = found.folders.iter().map(|f| f.path.clone()).collect();
    clean(&mut library, &found, &all, &[]);
    assert!(
        walk(dir.path()).iter().any(|p| p.ends_with("logo.jpg")),
        "every copy went"
    );
}

/// A loose film moved out of a folder says nothing about the user's folders beside it.
#[test]
fn notes_beside_a_moved_film_are_not_offered() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "mine/Heat.1995.mkv", "heat");
    write(dir.path(), "mine/diary/today.txt", "dear diary");
    write(dir.path(), "mine/book.epub", "book");
    let mut library = Library::create(dir.path(), "Movies", "movies").unwrap();
    analyze(&mut library);
    organize(&mut library);
    assert!(!dir.path().join("mine/Heat.1995.mkv").exists());
    let found = library.leftovers().unwrap();
    assert!(found.folders.is_empty(), "{found:?}");
    assert_eq!(found.kept.len(), 1);
}

/// The same subtitle already lies with the movie: no second one is put beside it.
#[test]
fn a_subtitle_the_movie_has_already_is_not_doubled() {
    let (dir, mut library) = organized(&[]);
    let video = walk(dir.path())
        .into_iter()
        .find(|p| p.ends_with(".mkv") && p.contains("Heat"))
        .unwrap();
    write(dir.path(), &video.replace(".mkv", ".srt"), "words");
    write(
        dir.path(),
        &format!("{HEAT}/Heat.1995.1080p-GRP.srt"),
        "words",
    );
    analyze(&mut library);
    let moves = organize(&mut library);
    assert!(moves.is_empty(), "{moves:?}");
}
