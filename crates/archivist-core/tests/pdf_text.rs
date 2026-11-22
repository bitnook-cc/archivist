//! Every page's text of a PDF through the helper's `--text` mode
//! (`thumbs::render::pdf_text`), with the fake helper (`tests/support/fake_render.rs`),
//! which answers, crashes, hangs or breaks the protocol by file name.

use archivist_core::{
    thumbs::render::{
        pdf_text, text_limit, OutlineEntry, TextHeader, TextOutcome, TextPage, MAX_TEXT_LINE,
    },
    RenderConfig,
};
use std::{
    fs,
    ops::ControlFlow,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn fake(dir: &Path) -> RenderConfig {
    let lib = dir.join("pdfium.fake");
    fs::write(&lib, b"").unwrap();
    RenderConfig::new(env!("CARGO_BIN_EXE_archivist-fake-render"), lib)
}

fn file(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, b"%PDF-1.4 fake").unwrap();
    path
}

/// `pdf_text` on a file named `name`, with the pages it handed out.
fn read(name: &str, timeout: Duration) -> (TextOutcome, Vec<TextPage>) {
    let dir = tempfile::tempdir().unwrap();
    let config = fake(dir.path());
    let path = file(dir.path(), name);
    let mut pages = Vec::new();
    let outcome = pdf_text(&config, &path, timeout, |page| {
        pages.push(page);
        ControlFlow::Continue(())
    });
    (outcome, pages)
}

#[test]
fn pages_labels_and_the_outline_arrive_in_order() {
    let (outcome, pages) = read("book.pdf", Duration::from_secs(15));
    let TextOutcome::Done(text) = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(
        text.header,
        TextHeader {
            pages: 3,
            labels: true
        }
    );
    assert_eq!(pages.len(), 3);
    for (n, page) in pages.iter().enumerate() {
        assert_eq!(page.page as usize, n);
        assert_eq!(page.text, format!("text page {n}\n"));
        assert_eq!(page.chars as usize, page.text.chars().count());
        assert!(!page.truncated && !page.failed);
    }
    let labels: Vec<_> = pages.iter().map(|p| p.label.as_deref()).collect();
    assert_eq!(labels, [Some("i"), Some("ii"), Some("1")]);
    assert_eq!(text.outline.len(), 4);
    assert_eq!(
        text.outline[2],
        OutlineEntry {
            title: "Section 2.1".into(),
            depth: 1,
            page: Some(2)
        }
    );
    assert_eq!(text.outline[3].page, None);
    assert!(!text.outline_truncated);

    let (outcome, pages) = read("plain-nolabels.pdf", Duration::from_secs(15));
    let TextOutcome::Done(text) = outcome else {
        panic!("{outcome:?}")
    };
    assert!(!text.header.labels);
    assert!(text.outline.is_empty());
    assert!(pages.iter().all(|p| p.label.is_none()));
}

#[test]
fn the_callback_can_stop_a_long_book() {
    let dir = tempfile::tempdir().unwrap();
    let config = fake(dir.path());
    let path = file(dir.path(), "many-pages.pdf");
    let mut seen = 0;
    let outcome = pdf_text(&config, &path, Duration::from_secs(15), |_| {
        seen += 1;
        if seen == 10 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    assert!(matches!(outcome, TextOutcome::Cancelled), "{outcome:?}");
    assert_eq!(seen, 10);

    // Uninterrupted, all 500 arrive.
    let (outcome, pages) = read("many-pages.pdf", Duration::from_secs(15));
    assert!(matches!(outcome, TextOutcome::Done(_)), "{outcome:?}");
    assert_eq!(pages.len(), 500);
}

#[test]
fn a_crash_after_some_pages_is_a_crash() {
    let (outcome, pages) = read("crash.pdf", Duration::from_secs(15));
    assert!(matches!(outcome, TextOutcome::Crashed(_)), "{outcome:?}");
    // What arrived before the crash went to the callback; it does not count.
    assert_eq!(pages.len(), 1);
}

#[test]
fn a_hanging_helper_is_stopped_and_timed_out_not_crashed() {
    let started = Instant::now();
    let (outcome, pages) = read("hang.pdf", Duration::from_secs(1));
    let TextOutcome::TimedOut(message) = outcome else {
        panic!("{outcome:?}")
    };
    assert!(message.contains("stopped"), "{message}");
    assert_eq!(pages.len(), 1);
    // 1 s × (1 + 3/60) + 2 s grace, far from the fake's minute.
    assert!(started.elapsed() < Duration::from_secs(20));

    // Its own watchdog (exit 7) is a timeout too.
    let (outcome, _) = read("selftimeout.pdf", Duration::from_secs(15));
    assert!(matches!(outcome, TextOutcome::TimedOut(_)), "{outcome:?}");
}

#[test]
fn exit_codes_map_to_outcomes() {
    let (outcome, _) = read("encrypted.pdf", Duration::from_secs(15));
    assert!(
        matches!(&outcome, TextOutcome::Declined(m) if m.contains("encrypted")),
        "{outcome:?}"
    );
    let (outcome, _) = read("unreadable.pdf", Duration::from_secs(15));
    assert!(matches!(outcome, TextOutcome::Declined(_)), "{outcome:?}");
    let (outcome, _) = read("nolib.pdf", Duration::from_secs(15));
    assert!(
        matches!(outcome, TextOutcome::Unavailable(_)),
        "{outcome:?}"
    );

    // Over the render cap: the helper declines (6) without opening it.
    let dir = tempfile::tempdir().unwrap();
    let config = fake(dir.path()).with_max_bytes(4);
    let path = file(dir.path(), "big.pdf");
    let outcome = pdf_text(&config, &path, Duration::from_secs(15), |_| {
        ControlFlow::Continue(())
    });
    assert!(
        matches!(&outcome, TextOutcome::Declined(m) if m.contains("too large")),
        "{outcome:?}"
    );

    // A helper that is not there is unavailable, not a crash.
    let config = RenderConfig::new(dir.path().join("missing.exe"), dir.path().join("x"));
    let outcome = pdf_text(&config, &path, Duration::from_secs(15), |_| {
        ControlFlow::Continue(())
    });
    assert!(
        matches!(outcome, TextOutcome::Unavailable(_)),
        "{outcome:?}"
    );
}

#[test]
fn protocol_errors_are_crashes() {
    for (name, expect) in [
        ("longline.pdf", "longer than"),
        ("toomuch.pdf", "too much text"),
        ("garbage.pdf", "unreadable answer"),
        ("outoforder.pdf", "was due"),
        ("incomplete.pdf", "incomplete"),
    ] {
        let (outcome, pages) = read(name, Duration::from_secs(15));
        match outcome {
            TextOutcome::Crashed(message) => {
                assert!(message.contains(expect), "{name}: {message}")
            }
            other => panic!("{name}: {other:?}"),
        }
        if name != "incomplete.pdf" {
            assert!(pages.is_empty(), "{name}: {pages:?}");
        }
    }
    assert_eq!(MAX_TEXT_LINE, 8 * 1024 * 1024);
}

#[test]
fn the_time_limit_grows_with_the_page_count() {
    let base = Duration::from_secs(15);
    assert_eq!(text_limit(base, 0), base);
    assert_eq!(text_limit(base, 300), Duration::from_secs(90));
    assert_eq!(text_limit(base * 4, 300), Duration::from_secs(360));
    // A page count from a hostile file buys no more than 20 000 pages' worth.
    assert_eq!(text_limit(base, u64::MAX), text_limit(base, 20_000));
    assert!(text_limit(base, 20_000) < Duration::from_secs(90 * 60));
}
