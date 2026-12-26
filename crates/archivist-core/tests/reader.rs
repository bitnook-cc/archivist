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
fn page_searches_keep_only_well_formed_matches() {
    use archivist_core::reader::pdf::{find_terms, MAX_FIND_TERMS, MAX_FIND_TERM_CHARS};
    let dir = tempfile::tempdir().unwrap();
    let path = pdf(dir.path(), "book.pdf");
    let book = PdfBook::open(&fake(dir.path()), &path, Duration::from_secs(60)).unwrap();
    let found = book.find(1, &["grapple".into(), "attack".into()]).unwrap();
    // A term that wasn't sent and a rectangle that isn't four numbers are dropped;
    // fractions outside the page are clamped.
    assert_eq!(found.matches.len(), 2, "{found:?}");
    assert_eq!(found.matches[0].term, 0);
    assert_eq!(found.matches[0].rects, vec![[0.1, 0.2, 0.3, 0.25]]);
    assert_eq!(found.matches[1].rects, vec![[0.0, 0.5, 1.0, 0.6]]);
    assert!(found.truncated);
    assert!(matches!(
        book.find(3, &["a".into()]),
        Err(ReaderError::OutOfRange(3))
    ));
    // No terms: nothing asked, nothing found.
    assert!(book.find(0, &["  ".into()]).unwrap().matches.is_empty());
    // Same helper for searches and pages.
    assert_eq!(
        book.page(0, 900).unwrap().bytes.as_slice(),
        b"page 0 at 900"
    );
    assert_eq!(starts(&path), 1);

    // Terms are cleaned and capped.
    let terms: Vec<String> = [" special   attack ", "Grapple", "grapple", ""]
        .iter()
        .map(|s| s.to_string())
        .chain((0..40).map(|i| format!("t{i}")))
        .chain(["é".repeat(300)])
        .collect();
    let cleaned = find_terms(&terms);
    assert_eq!(cleaned[0], "special attack");
    assert_eq!(cleaned[1], "Grapple");
    assert_eq!(cleaned[2], "t0");
    assert_eq!(cleaned.len(), MAX_FIND_TERMS);
    let long = find_terms(&["é".repeat(300)]);
    assert_eq!(long[0].chars().count(), MAX_FIND_TERM_CHARS);
}

#[test]
fn the_outline_comes_from_the_helper_once_and_keeps_what_is_well_formed() {
    let dir = tempfile::tempdir().unwrap();
    let path = pdf(dir.path(), "book.pdf");
    let book = PdfBook::open(&fake(dir.path()), &path, Duration::from_secs(60)).unwrap();
    let outline = book.outline().unwrap();
    let items: Vec<(&str, u32, Option<usize>)> = outline
        .iter()
        .map(|i| (i.title.as_str(), i.depth, i.page))
        .collect();
    assert_eq!(
        items,
        [
            ("Chapter 1", 0, Some(0)),
            ("Section 1.1", 1, Some(1)),
            ("Elsewhere", 1, None),
            ("Chapter 2", 0, Some(2)),
            ("Too far", 0, None),
        ]
    );
    // Kept: asked again, the same, and pages still draw.
    assert_eq!(book.outline().unwrap(), outline);
    assert!(book.page(1, 800).is_ok());
    // A helper that does not know the request: an error, and the book carries on.
    let old = pdf(dir.path(), "nooutline.pdf");
    let book = PdfBook::open(&fake(dir.path()), &old, Duration::from_secs(60)).unwrap();
    assert!(book.outline().is_err());
    assert!(book.page(0, 800).is_ok());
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
fn a_crashed_page_is_tried_once_more_when_the_reader_asks_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = pdf(dir.path(), "crash.pdf");
    let book = PdfBook::open(&fake(dir.path()), &path, Duration::from_secs(60)).unwrap();
    // More crashes than MAX_CRASHES: each asked-for retry gets one helper, no more.
    let tries = archivist_core::reader::pdf::MAX_CRASHES as usize + 2;
    for n in 1..=tries {
        assert!(matches!(book.page(1, 800), Err(ReaderError::Crashed(_))));
        assert_eq!(starts(&path), n);
        assert!(matches!(book.page(1, 800), Err(ReaderError::Crashed(_))));
        assert_eq!(starts(&path), n, "refused until asked for again");
        book.allow_retry(1);
    }
    // Another page of a document that crashed that often draws once asked for again.
    book.allow_retry(2);
    assert!(book.page(2, 800).is_ok());
}

/// Review X6: a page that misses its time limit is stopped, but it is not a crash:
/// asked again it gets a longer limit, and timeouts never disable the document.
#[test]
fn a_page_that_takes_too_long_is_stopped_and_tried_again_later() {
    let dir = tempfile::tempdir().unwrap();
    let path = pdf(dir.path(), "hang.pdf");
    let book = PdfBook::open(&fake(dir.path()), &path, Duration::from_secs(60)).unwrap();
    let started = Instant::now();
    let err = book.page(1, 800).unwrap_err();
    assert!(
        matches!(&err, ReaderError::Io(e) if e.kind() == std::io::ErrorKind::TimedOut),
        "{err}"
    );
    assert!(err.to_string().contains("too long"), "{err}");
    // The 1 s limit plus the grace period, not the minute the fake sleeps.
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(!book.helper_running());
    assert!(book.page(0, 800).is_ok());

    // Asked again: tried (not refused as a crashed page), with four times the limit.
    let started = Instant::now();
    let err = book.page(1, 800).unwrap_err();
    assert!(matches!(&err, ReaderError::Io(_)), "{err}");
    assert!(started.elapsed() >= Duration::from_secs(4));
    // More timeouts than MAX_CRASHES: the other pages still draw.
    for _ in 1..archivist_core::reader::pdf::MAX_CRASHES {
        let _ = book.page(1, 800);
    }
    assert!(book.page(2, 800).is_ok());
}

#[test]
fn answers_that_break_the_protocol_count_as_a_crash() {
    let dir = tempfile::tempdir().unwrap();
    let path = pdf(dir.path(), "garbage.pdf");
    let book = PdfBook::open(&fake(dir.path()), &path, Duration::from_secs(60)).unwrap();
    assert!(matches!(book.page(1, 800), Err(ReaderError::Crashed(_))));
    assert!(book.page(2, 800).is_ok());

    // Review X7: an answer for another page than the one asked for.
    let path = pdf(dir.path(), "wrongpage.pdf");
    let book = PdfBook::open(&fake(dir.path()), &path, Duration::from_secs(60)).unwrap();
    assert!(matches!(book.page(1, 800), Err(ReaderError::Crashed(_))));
    assert_eq!(
        book.page(2, 800).unwrap().bytes.as_slice(),
        b"page 2 at 800"
    );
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
    // The helper says the file is too large (the fake by name; the real one by
    // `--max-bytes`).
    assert!(matches!(
        PdfBook::open(
            &config,
            &pdf(dir.path(), "toolarge.pdf"),
            Duration::from_secs(60)
        ),
        Err(ReaderError::TooLarge)
    ));
}

/// What the fake helper was told as `--max-bytes`, per start.
fn caps(path: &Path) -> Vec<String> {
    let mut calls = path.as_os_str().to_owned();
    calls.push(".calls");
    fs::read_to_string(PathBuf::from(calls))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once("max-bytes=").map(|(_, v)| v.to_owned()))
        .collect()
}

/// A file of `len` bytes that starts like a PDF (the rest is zeros, never written).
fn big_pdf(dir: &Path, name: &str, len: u64) -> PathBuf {
    let path = dir.join(name);
    let mut file = fs::File::create(&path).unwrap();
    std::io::Write::write_all(&mut file, b"%PDF-1.4\n").unwrap();
    file.set_len(len).unwrap();
    path
}

#[test]
fn the_helper_gets_the_render_cap_not_the_extraction_cap() {
    let dir = tempfile::tempdir().unwrap();
    let path = pdf(dir.path(), "book.pdf");
    let book = PdfBook::open(&fake(dir.path()), &path, Duration::from_secs(60)).unwrap();
    assert!(book.page(0, 800).is_ok());
    assert_eq!(
        caps(&path),
        [archivist_core::thumbs::render::MAX_RENDER_PDF_BYTES.to_string()]
    );
    assert_eq!(
        archivist_core::thumbs::render::MAX_RENDER_PDF_BYTES,
        4 * 1024 * 1024 * 1024
    );
}

#[test]
fn the_render_cap_is_checked_before_a_helper_starts() {
    let dir = tempfile::tempdir().unwrap();
    let path = pdf(dir.path(), "book.pdf");
    let len = fs::metadata(&path).unwrap().len();
    // Exactly at the cap: opens, and the helper is told the same cap.
    let at = fake(dir.path()).with_max_bytes(len);
    assert!(PdfBook::open(&at, &path, Duration::from_secs(60)).is_ok());
    assert_eq!(caps(&path), [len.to_string()]);
    // One byte over: refused here, no helper started.
    let under = fake(dir.path()).with_max_bytes(len - 1);
    let err = PdfBook::open(&under, &path, Duration::from_secs(60)).unwrap_err();
    assert!(matches!(err, ReaderError::TooLarge), "{err}");
    assert_eq!(starts(&path), 1);
}

#[test]
fn pdfs_over_the_extraction_cap_open_in_the_reader() {
    let dir = tempfile::tempdir().unwrap();
    // 200 MB + 1: refused before ("the document is too large"), the helper's now.
    let path = big_pdf(dir.path(), "big.pdf", 200 * 1024 * 1024 + 1);
    let book = PdfBook::open(&fake(dir.path()), &path, Duration::from_secs(60)).unwrap();
    assert_eq!(
        book.page(0, 900).unwrap().bytes.as_slice(),
        b"page 0 at 900"
    );
}

#[test]
fn deeply_nested_pdfs_are_left_to_the_helper() {
    // No PDF is parsed in this process; the helper is isolated, so a
    // deeply nested PDF simply goes to it (a crash there fails the open
    // or that page, calmly).
    let dir = tempfile::tempdir().unwrap();
    let deep = dir.path().join("deep.pdf");
    let mut bytes = b"%PDF-1.4\n1 0 obj\n".to_vec();
    bytes.extend(std::iter::repeat_n(b'[', 100_000));
    fs::write(&deep, bytes).unwrap();
    let book = PdfBook::open(&fake(dir.path()), &deep, Duration::from_secs(60)).unwrap();
    assert!(book.page(0, 800).is_ok());
    assert_eq!(starts(&deep), 1);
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
