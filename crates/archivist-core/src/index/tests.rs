//! Worker tests with an in-process text source and simulated crashes around the
//! document transaction (`store::CRASH_AT`, like `filing::tests`): every hash keeps
//! exactly one searchable generation, no page is returned twice, and each hit shows the
//! text of its own file.

use super::{
    search,
    store::{IndexFolder, TextIndex, CRASH_AT},
    worker::{PdfSource, Worker},
    SearchOptions,
};
use crate::{
    thumbs::render::{PdfText, TextHeader, TextOutcome, TextPage},
    ContentHash, Library, NoProgress, ReadOnlyLibrary,
};
use std::{
    ops::ControlFlow,
    path::Path,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Duration,
};

/// Pages are the file's lines starting with `page:`.
#[derive(Default)]
struct LinesSource {
    reads: AtomicUsize,
}

impl PdfSource for LinesSource {
    fn timeout(&self) -> Duration {
        Duration::from_secs(15)
    }

    fn read(
        &self,
        path: &Path,
        _timeout: Duration,
        on_page: &mut dyn FnMut(TextPage) -> ControlFlow<()>,
    ) -> TextOutcome {
        self.reads.fetch_add(1, Ordering::Relaxed);
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let pages: Vec<&str> = text
            .lines()
            .filter_map(|l| l.strip_prefix("page:"))
            .collect();
        for (n, page) in pages.iter().enumerate() {
            let page = TextPage {
                page: n as u32,
                label: Some((n + 1).to_string()),
                chars: page.chars().count() as u32,
                text: (*page).to_owned(),
                truncated: false,
                failed: false,
            };
            if on_page(page).is_break() {
                return TextOutcome::Cancelled;
            }
        }
        TextOutcome::Done(PdfText {
            header: TextHeader {
                pages: pages.len() as u32,
                labels: true,
            },
            outline: Vec::new(),
            outline_truncated: false,
        })
    }
}

fn pdf(pages: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    for page in pages {
        out.extend_from_slice(format!("page:{page}\n").as_bytes());
    }
    out
}

fn pass(library: &ReadOnlyLibrary, source: &LinesSource) -> crate::Result<super::IndexReport> {
    let mut index = TextIndex::open_writer(library)?;
    let source: Box<dyn PdfSource + '_> = Box::new(Borrowed(source));
    let report =
        Worker::with_source(library, &mut index, source).run(&NoProgress, &AtomicBool::new(false));
    report
}

struct Borrowed<'a>(&'a LinesSource);

impl PdfSource for Borrowed<'_> {
    fn timeout(&self) -> Duration {
        self.0.timeout()
    }
    fn read(
        &self,
        path: &Path,
        timeout: Duration,
        on_page: &mut dyn FnMut(TextPage) -> ControlFlow<()>,
    ) -> TextOutcome {
        self.0.read(path, timeout, on_page)
    }
}

/// `(hash, page, snippet)` of every hit for `q`.
fn hits(library: &ReadOnlyLibrary, q: &str) -> Vec<(ContentHash, u32, String)> {
    let index = super::open_for_search(library).unwrap();
    let found = search(library, &index, q, &SearchOptions::default()).unwrap();
    found
        .books
        .iter()
        .flat_map(|b| b.pages.iter())
        .map(|p| {
            (
                p.citation.hash,
                p.citation.at.page.unwrap_or(0),
                p.snippet.clone(),
            )
        })
        .collect()
}

fn generations(library: &ReadOnlyLibrary, hash: &ContentHash) -> (u32, u64, u64) {
    let index = TextIndex::open_reader(library).unwrap().unwrap();
    let doc = index.doc(hash).unwrap().unwrap();
    let docs: u64 = index
        .conn()
        .query_row("SELECT count(*) FROM docs WHERE hash = ?1", [hash], |r| {
            r.get(0)
        })
        .unwrap();
    let fts: u64 = index
        .conn()
        .query_row("SELECT count(*) FROM units", [], |r| r.get(0))
        .unwrap();
    (doc.gen, docs, fts)
}

fn setup() -> (tempfile::TempDir, Library, ContentHash) {
    crate::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("Book.pdf"),
        pdf(&["The ice dragon sleeps.", "Grappling rules."]),
    )
    .unwrap();
    let mut library = Library::create(dir.path(), "Test", "ttrpg").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let hash = ContentHash::from(blake3::hash(
        &std::fs::read(dir.path().join("Book.pdf")).unwrap(),
    ));
    (dir, library, hash)
}

#[test]
fn an_interrupted_first_index_stores_nothing_and_is_redone() {
    for point in ["before_tx", "in_tx"] {
        let (dir, _writer, hash) = setup();
        let library = ReadOnlyLibrary::open(dir.path()).unwrap();
        let source = LinesSource::default();
        CRASH_AT.with(|c| c.set(Some(point)));
        assert!(pass(&library, &source).is_err(), "{point}");
        let index = TextIndex::open_reader(&library).unwrap().unwrap();
        assert!(index.doc(&hash).unwrap().is_none(), "{point}");
        let queued: u64 = index
            .conn()
            .query_row("SELECT count(*) FROM queue", [], |r| r.get(0))
            .unwrap();
        assert_eq!(queued, 1, "{point}");
        drop(index);
        let report = pass(&library, &source).unwrap();
        assert_eq!((report.indexed, report.pages, report.queued), (1, 2, 0));
        assert_eq!(generations(&library, &hash), (1, 1, 2));
        assert_eq!(hits(&library, "dragon").len(), 1);
    }
}

#[test]
fn an_interrupted_re_index_keeps_one_generation_searchable() {
    for point in ["before_tx", "in_tx", "after_tx"] {
        let (dir, _writer, hash) = setup();
        let library = ReadOnlyLibrary::open(dir.path()).unwrap();
        let source = LinesSource::default();
        pass(&library, &source).unwrap();
        assert_eq!(generations(&library, &hash), (1, 1, 2));
        // An older TEXT_VERSION: the hash is read again (a new generation).
        {
            let index = TextIndex::open_writer(&library).unwrap();
            index
                .conn()
                .execute("UPDATE docs SET text_version = 0", [])
                .unwrap();
        }
        CRASH_AT.with(|c| c.set(Some(point)));
        assert!(pass(&library, &source).is_err(), "{point}");
        // Whatever the point: exactly one generation, every page once, own text.
        let (gen, docs, units) = generations(&library, &hash);
        assert_eq!((docs, units), (1, 2), "{point}");
        assert_eq!(gen, if point == "after_tx" { 2 } else { 1 }, "{point}");
        let found = hits(&library, "dragon OR grappling");
        assert_eq!(found.len(), 2, "{point}: {found:?}");
        assert!(found[0].2.contains("dragon") || found[0].2.contains("Grappling"));
        // Restarted: finished, nothing twice.
        let report = pass(&library, &source).unwrap();
        assert_eq!(report.queued, 0, "{point}");
        assert_eq!(generations(&library, &hash), (2, 1, 2), "{point}");
        assert_eq!(hits(&library, "dragon OR grappling").len(), 2);
        // Generation numbers are never reused, also after a purge.
        let mut index = TextIndex::open_writer(&library).unwrap();
        index.purge(&hash).unwrap();
        drop(index);
        pass(&library, &source).unwrap();
        assert_eq!(generations(&library, &hash).0, 3, "{point}");
    }
}

#[test]
fn a_cancelled_pass_writes_no_partial_document() {
    let (dir, _writer, hash) = setup();
    let library = ReadOnlyLibrary::open(dir.path()).unwrap();
    let source = LinesSource::default();
    let mut index = TextIndex::open_writer(&library).unwrap();
    let cancel = AtomicBool::new(true);
    let report = Worker::with_source(&library, &mut index, Box::new(Borrowed(&source)))
        .run(&NoProgress, &cancel)
        .unwrap();
    assert!(report.cancelled);
    assert_eq!(report.indexed, 0);
    assert!(index.doc(&hash).unwrap().is_none());
    assert_eq!(source.reads.load(Ordering::Relaxed), 0);
}

#[test]
fn the_index_engine_is_rebuilt_from_stored_text_on_a_new_index_version() {
    let (dir, _writer, _hash) = setup();
    let library = ReadOnlyLibrary::open(dir.path()).unwrap();
    let source = LinesSource::default();
    pass(&library, &source).unwrap();
    {
        let index = TextIndex::open_writer(&library).unwrap();
        index.set_meta("index_version", "0").unwrap();
        // Empty the engine to prove the rebuild refills it.
        index
            .conn()
            .execute_batch("DELETE FROM fts_exact; DELETE FROM fts_stem;")
            .unwrap();
    }
    assert!(hits(&library, "dragon").is_empty());
    drop(TextIndex::open_writer(&library).unwrap());
    assert_eq!(hits(&library, "dragon").len(), 1);
    assert_eq!(
        source.reads.load(Ordering::Relaxed),
        1,
        "no file read again"
    );
}

#[test]
fn only_one_writer_at_a_time() {
    let (dir, _writer, _hash) = setup();
    let library = ReadOnlyLibrary::open(dir.path()).unwrap();
    let first = TextIndex::open_writer(&library).unwrap();
    let second = TextIndex::open_writer(&library).unwrap_err();
    assert!(matches!(second, crate::Error::IndexBusy(_)), "{second:?}");
    drop(first);
    TextIndex::open_writer(&library).unwrap();
}

/// Whoever looks while a writer creates the index finds no index or a whole one, never
/// some of its tables (the writer is stopped half-way here).
#[test]
fn a_reader_never_sees_a_half_created_index() {
    let dir = tempfile::tempdir().unwrap();
    let folder = IndexFolder {
        path: dir.path().join("index"),
        copy_of: None,
    };
    CRASH_AT.with(|c| c.set(Some("creating")));
    assert!(TextIndex::open_writer_at(folder.clone(), "test").is_err());
    assert!(TextIndex::open_reader_at(folder.clone()).unwrap().is_none());

    drop(TextIndex::open_writer_at(folder.clone(), "test").unwrap());
    assert!(TextIndex::open_reader_at(folder).unwrap().is_some());
}
