//! Thumbnails through the library, the stamp handle and the lock-free history (M6).

use archivist_core::{
    history_at, stamp, ContentHash, Error, Library, NoProgress, StampHandle, ThumbSize, Thumbs,
};
use image::{ImageFormat, Rgb, RgbImage};
use std::{
    fs,
    io::{Cursor, Write},
    path::Path,
    sync::atomic::AtomicBool,
};

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    RgbImage::from_pixel(w, h, Rgb([30, 60, 90]))
        .write_to(&mut out, ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

fn cbz(pages: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut out);
        for (name, bytes) in pages {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }
    out.into_inner()
}

fn write(root: &Path, rel: &str, bytes: &[u8]) -> ContentHash {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    ContentHash::from(blake3::hash(bytes))
}

fn assert_send_sync<T: Send + Sync + Clone + 'static>() {}

#[test]
fn library_thumbnails_are_lazy_cached_and_batchable() {
    archivist_core::home::isolate_for_tests();
    assert_send_sync::<Thumbs>();
    let dir = tempfile::tempdir().unwrap();
    let page = png(800, 1200);
    let a = write(dir.path(), "Saga/Saga v01.cbz", &cbz(&[("001.png", &page)]));
    let b = write(
        dir.path(),
        "Saga/Saga v02.cbz",
        &cbz(&[("cover.png", &page)]),
    );
    let text = write(dir.path(), "notes.pdf", b"%PDF-1.4 not really a pdf");
    let mut library = Library::create(dir.path(), "T", "comics").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();

    let path = library.thumbnail(&a, ThumbSize::Small).unwrap().unwrap();
    assert!(path.starts_with(dir.path().join(".archivist").join("thumbs")));
    assert_eq!(image::image_dimensions(&path).unwrap(), (171, 256));
    let large = library.thumbnail(&a, ThumbSize::Large).unwrap().unwrap();
    assert_eq!(image::image_dimensions(&large).unwrap(), (341, 512));
    // Broken files are remembered as having no cover.
    assert_eq!(library.thumbnail(&text, ThumbSize::Small).unwrap(), None);
    assert!(matches!(
        library.thumbnail(&ContentHash([9; 32]), ThumbSize::Small),
        Err(Error::HashNotFound(_))
    ));

    let report = library
        .thumbnails_generate(
            &[a, b, text, ContentHash([9; 32])],
            &NoProgress,
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(
        (report.generated, report.cached, report.unavailable),
        (1, 2, 1),
        "{report:?}"
    );

    // The cache is disposable.
    library.thumbs().clear().unwrap();
    assert!(library.thumbnail(&b, ThumbSize::Large).unwrap().is_some());

    // Off the library: sources looked up once, rendered elsewhere.
    let sources = library.thumb_sources(&[a]).unwrap();
    let thumbs = library.thumbs();
    let handle = std::thread::spawn(move || {
        thumbs.generate_all(&sources, &NoProgress, &AtomicBool::new(false))
    });
    let off = handle.join().unwrap();
    assert_eq!(off.generated, 1);
}

#[test]
fn stamp_handle_beats_while_the_library_is_busy() {
    archivist_core::home::isolate_for_tests();
    assert_send_sync::<StampHandle>();
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.cbz", &cbz(&[("1.png", &png(4, 4))]));
    let mut library = Library::create(dir.path(), "T", "comics").unwrap();
    let meta = library.meta_dir();
    let handle = library.stamp_handle();
    let before = stamp::read(&meta).unwrap();
    // A scan holds `&mut library`; the handle beats from another thread meanwhile.
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            for _ in 0..3 {
                handle.heartbeat().unwrap();
            }
        });
        library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
        worker.join().unwrap();
    });
    let after = stamp::read(&meta).unwrap();
    assert!(after.heartbeat >= before.heartbeat);
    assert_eq!(after.machine_id, before.machine_id);
    library.heartbeat().unwrap();
    drop(library);
    assert!(stamp::read(&meta).is_none());
    // A handle outliving its library never brings the stamp back.
    handle.heartbeat().unwrap();
    assert!(stamp::read(&meta).is_none());
    assert!(!handle.is_open());
}

#[test]
fn history_is_readable_without_opening_the_library() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(history_at(dir.path()), Err(Error::NotLibrary(_))));
    write(dir.path(), "x.cbz", &cbz(&[("1.png", &png(4, 4))]));
    let mut library = Library::create(dir.path(), "T", "comics").unwrap();
    assert!(history_at(dir.path()).unwrap().is_empty());
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let uid = library
        .catalog()
        .items_query(&archivist_core::ItemFilter::default(), None, 10)
        .unwrap()
        .items[0]
        .uid
        .clone();
    let mut fields = serde_json::Map::new();
    fields.insert("volume".into(), 1.into());
    library
        .item_assign_path(&uid, &["Marvel", "X-Men"], fields)
        .unwrap();
    let plan = library.plan(&archivist_core::PlanScope::All).unwrap();
    library
        .apply(&plan, &NoProgress, &AtomicBool::new(false))
        .unwrap();
    // Readable while the library is open (and locked).
    let history = history_at(dir.path()).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].moved, 1);
    assert_eq!(history, library.history_list().unwrap());
}

#[test]
fn items_have_cover_hashes() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let a = write(dir.path(), "a.cbz", &cbz(&[("1.png", &png(4, 4))]));
    let mut library = Library::create(dir.path(), "T", "comics").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let all = library.catalog().cover_hashes_all().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].1, a);
    assert_eq!(
        library.catalog().cover_hashes(&[all[0].0, 999]).unwrap(),
        all
    );
}

/// The committed CBR / CB7 fixtures (`tests/fixtures/`, written by the ignored test
/// `extract::archive::tests::write_committed_fixtures`): each holds a blue
/// `page01.png`, a red 40×60 `cover.png` and a ComicInfo.xml for Image › Saga.
#[test]
fn cbr_and_cb7_covers_and_comicinfo_by_their_real_container() {
    archivist_core::home::isolate_for_tests();
    // RAR and 7z are read by the archive helper process.
    archivist_core::unpack::set_helper(env!("CARGO_BIN_EXE_archivist-unpack"), Vec::new());
    let dir = tempfile::tempdir().unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let cases = [
        ("rar4.cbr", "a/One 001.cbr", "application/vnd.comicbook-rar"),
        (
            "rar5-solid.cbr",
            "b/Two 001.cbr",
            "application/vnd.comicbook-rar",
        ),
        ("comic.cb7", "c/Three 001.cb7", "application/x-cb7"),
        // A ".cbr" that is really a ZIP goes through the ZIP path.
        (
            "zip-named.cbr",
            "d/Four 001.cbr",
            "application/vnd.comicbook+zip",
        ),
    ];
    let hashes: Vec<ContentHash> = cases
        .iter()
        .map(|(fixture, rel, _)| write(dir.path(), rel, &fs::read(fixtures.join(fixture)).unwrap()))
        .collect();
    let mut library = Library::create(dir.path(), "T", "comics").unwrap();
    // Every match waits for the user here.
    let mut config = library.config().clone();
    config.organize.automatic = false;
    library.save_config(config).unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let sources = library.thumb_sources(&hashes).unwrap();
    for ((fixture, _, media_type), hash) in cases.iter().zip(&hashes) {
        let source = sources.iter().find(|s| s.hash == *hash).unwrap();
        assert_eq!(source.media_type, *media_type, "{fixture}");
        let path = library
            .thumbnail(hash, ThumbSize::Small)
            .unwrap()
            .unwrap_or_else(|| panic!("{fixture} has a cover"));
        let thumb = image::open(&path).unwrap().to_rgb8();
        assert_eq!(thumb.dimensions(), (40, 60), "{fixture}: not enlarged");
        let px = thumb.get_pixel(20, 30);
        assert!(
            px[0] > 150 && px[2] < 80,
            "{fixture}: the cover page, not page01: {px:?}"
        );
    }

    library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    let page = library
        .catalog()
        .suggestions_list(&Default::default(), None, 10)
        .unwrap();
    assert_eq!(page.suggestions.len(), 4, "{:?}", page.suggestions);
    for suggestion in &page.suggestions {
        let names: Vec<&str> = suggestion.path.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["Image", "Saga"], "{:#?}", suggestion.reasons);
    }
}
