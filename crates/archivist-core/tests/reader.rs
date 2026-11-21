//! The reader's PDF side through the helper's `--serve` protocol, with the fake helper
//! (`tests/support/fake_render.rs`) that draws, crashes, hangs or goes idle by file
//! name. The real helper with real PDFium is tested in `crates/archivist-render`.

use archivist_core::{
    reader::{PdfBook, ReaderError},
    RenderConfig,
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn fake(dir: &Path) -> RenderConfig {
    let lib = dir.join("pdfium.fake");
    fs::write(&lib, b"").unwrap();
    RenderConfig::new(env!("CARGO_BIN_EXE_archivist-fake-render"), lib)
        .with_timeout(Duration::from_secs(1))
}

fn pdf(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, b"%PDF-1.4\n%%EOF\n").unwrap();
    path
}

fn starts(path: &Path) -> usize {
    let mut calls = path.as_os_str().to_owned();
    calls.push(".calls");
    fs::read_to_string(PathBuf::from(calls))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

#[test]
fn pages_are_drawn_by_one_helper_and_cached() {
    let dir = tempfile::tempdir().unwrap();
    let path = pdf(dir.path(), "book.pdf");
    let book = PdfBook::open(&fake(dir.path()), &path, Duration::from_secs(60)).unwrap();
    assert_eq!(book.page_count(), 3);
    assert_eq!(book.info().sizes, vec![[600.0, 800.0]; 3]);
    let page = book.page(0, 900).unwrap();
    assert_eq!(page.bytes.as_slice(), b"page 0 at 900");
    assert_eq!((page.width, page.height), (900, 1200));
    assert_eq!(
        book.page(2, 900).unwrap().bytes.as_slice(),
        b"page 2 at 900"
    );
    // Again: from the cache, same size.
    let again = book.page(0, 900).unwrap();
    assert_eq!((again.width, again.height), (900, 1200));
    // Widths are clamped.
    assert_eq!(book.page(1, 1).unwrap().bytes.as_slice(), b"page 1 at 16");
    assert_eq!(starts(&path), 1, "one helper for the whole document");
    assert!(book.helper_running());
}

#[test]
fn pages_out_of_range_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = pdf(dir.path(), "book.pdf");
    let book = PdfBook::open(&fake(dir.path()), &path, Duration::from_secs(60)).unwrap();
    assert!(matches!(book.page(3, 800), Err(ReaderError::OutOfRange(3))));
    assert!(matches!(
        book.page(usize::MAX, 800),
        Err(ReaderError::OutOfRange(_))
    ));
    assert!(book.page(0, 800).is_ok(), "the helper carries on");
}

#[test]
fn a_crash_fails_that_page_and_a_new_helper_draws_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let path = pdf(dir.path(), "crash.pdf");
    let book = PdfBook::open(&fake(dir.path()), &path, Duration::from_secs(60)).unwrap();
    assert!(book.page(0, 800).is_ok());
    assert!(matches!(book.page(1, 800), Err(ReaderError::Crashed(_))));
    assert!(!book.helper_running());
    // That page is not tried again (no crash loop)…
    assert!(matches!(book.page(1, 800), Err(ReaderError::Crashed(_))));
    assert_eq!(starts(&path), 1);
    // …but the next one starts a fresh helper.
    assert_eq!(
        book.page(2, 800).unwrap().bytes.as_slice(),
        b"page 2 at 800"
    );
    assert_eq!(starts(&path), 2);
}

#[test]
fn a_page_that_takes_too_long_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let path = pdf(dir.path(), "hang.pdf");
    let book = PdfBook::open(&fake(dir.path()), &path, Duration::from_secs(60)).unwrap();
    let started = Instant::now();
    let err = book.page(1, 800).unwrap_err();
    assert!(matches!(err, ReaderError::Crashed(_)), "{err}");
    assert!(err.to_string().contains("too long"), "{err}");
    // The 1 s limit plus the grace period, not the minute the fake sleeps.
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(!book.helper_running());
    assert!(book.page(0, 800).is_ok());
}

#[test]
fn answers_that_break_the_protocol_count_as_a_crash() {
    let dir = tempfile::tempdir().unwrap();
    let path = pdf(dir.path(), "garbage.pdf");
    let book = PdfBook::open(&fake(dir.path()), &path, Duration::from_secs(60)).unwrap();
    assert!(matches!(book.page(1, 800), Err(ReaderError::Crashed(_))));
    assert!(book.page(2, 800).is_ok());
}

#[test]
fn an_idle_helper_leaves_and_comes_back_quietly() {
    let dir = tempfile::tempdir().unwrap();
    let path = pdf(dir.path(), "book.pdf");
    let book = PdfBook::open(&fake(dir.path()), &path, Duration::from_secs(1)).unwrap();
    assert!(book.page(0, 800).is_ok());
    let deadline = Instant::now() + Duration::from_secs(10);
    while book.helper_running() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !book.helper_running(),
        "it left after a second without requests"
    );
    assert_eq!(
        book.page(1, 800).unwrap().bytes.as_slice(),
        b"page 1 at 800"
    );
    assert_eq!(starts(&path), 2);
}

#[test]
fn documents_that_cannot_be_opened() {
    let dir = tempfile::tempdir().unwrap();
    let config = fake(dir.path());
    let err = PdfBook::open(
        &config,
        &pdf(dir.path(), "encrypted.pdf"),
        Duration::from_secs(60),
    )
    .unwrap_err();
    assert!(matches!(err, ReaderError::Unreadable(_)), "{err}");
    assert!(err.to_string().contains("password"), "{err}");
    // No helper installed.
    let missing = RenderConfig::new(dir.path().join("nope.exe"), dir.path().join("pdfium.fake"));
    assert!(matches!(
        PdfBook::open(&missing, &pdf(dir.path(), "a.pdf"), Duration::from_secs(60)),
        Err(ReaderError::Unavailable(_))
    ));
    // Nested too deeply to be parsed safely: refused before any helper starts.
    let deep = dir.path().join("deep.pdf");
    let mut bytes = b"%PDF-1.4\n1 0 obj\n".to_vec();
    bytes.extend(std::iter::repeat_n(b'[', 100_000));
    fs::write(&deep, bytes).unwrap();
    assert!(matches!(
        PdfBook::open(&config, &deep, Duration::from_secs(60)),
        Err(ReaderError::Unreadable(_))
    ));
    assert_eq!(starts(&deep), 0);
}

#[test]
fn closing_stops_the_helper() {
    let dir = tempfile::tempdir().unwrap();
    let path = pdf(dir.path(), "book.pdf");
    let book = PdfBook::open(&fake(dir.path()), &path, Duration::from_secs(60)).unwrap();
    assert!(book.helper_running());
    let started = Instant::now();
    drop(book);
    assert!(started.elapsed() < Duration::from_secs(3));
}
