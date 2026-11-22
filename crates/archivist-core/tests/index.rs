//! Search inside books, phase 1a acceptance (`docs/indexing.md` §9 item 2) as far as the
//! core can check it, with the fake PDF helper (`tests/support/fake_render.rs`: a file's
//! `%%page <text>` lines are its pages). The same flow with real PDFs and PDFium is in
//! `crates/archivist-render/tests/pdfium.rs`.
//!
//! A rulebook and its supplement are two files of one item. The writing `Library` stays
//! open for the whole test (as the app keeps it), while the worker and search use the
//! read-only handle.

use archivist_core::{
    index::{self, IndexReport, SearchOptions, SearchResults, TextIndex, Worker, WorkerOptions},
    ContentFilter, ContentHash, ItemFilter, Library, NoProgress, ReadOnlyLibrary, RenderConfig,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

const RULEBOOK: &str = "Rulebook/Rulebook.pdf";
const SUPPLEMENT: &str = "Rulebook/Rulebook - Supplement.pdf";
const PHRASE: &str = "frost giant citadel";

fn pdf(pages: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    for page in pages {
        out.extend_from_slice(format!("%%page {page}\n").as_bytes());
    }
    out
}

fn write(root: &Path, rel: &str, bytes: &[u8]) -> ContentHash {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    ContentHash::from(blake3::hash(bytes))
}

fn renderer(dir: &Path) -> RenderConfig {
    let lib = dir.join("pdfium.fake");
    fs::write(&lib, b"").unwrap();
    RenderConfig::new(env!("CARGO_BIN_EXE_archivist-fake-render"), lib)
}

struct Fixture {
    dir: tempfile::TempDir,
    tools: tempfile::TempDir,
    library: Library,
    rulebook: ContentHash,
    supplement: ContentHash,
}

impl Fixture {
    fn new() -> Fixture {
        archivist_core::home::isolate_for_tests();
        let dir = tempfile::tempdir().unwrap();
        let rulebook = write(
            dir.path(),
            RULEBOOK,
            &pdf(&[
                "Contents and credits.",
                "You can grapple a creature that is no more than one size larger.",
                "The ice dragon lair is cold.",
            ]),
        );
        let supplement = write(
            dir.path(),
            SUPPLEMENT,
            &pdf(&[
                "Supplement introduction.",
                "Maps of the region.",
                &format!("Beyond the pass stands the {PHRASE}, carved from blue ice."),
            ]),
        );
        let mut library = Library::create(dir.path(), "Test", "ttrpg").unwrap();
        library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
        // Two files of one item.
        let a = library
            .catalog()
            .item_uid_by_hash(&rulebook)
            .unwrap()
            .unwrap();
        let b = library
            .catalog()
            .item_uid_by_hash(&supplement)
            .unwrap()
            .unwrap();
        if a != b {
            library.catalog_mut().item_join(&a, &[&b]).unwrap();
        }
        Fixture {
            dir,
            tools: tempfile::tempdir().unwrap(),
            library,
            rulebook,
            supplement,
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn uid(&self) -> String {
        self.library
            .catalog()
            .item_uid_by_hash(&self.rulebook)
            .unwrap()
            .unwrap()
    }

    fn scan(&mut self) {
        self.library
            .scan(&NoProgress, &AtomicBool::new(false))
            .unwrap();
    }

    fn pass_with(&self, renderer: Option<&RenderConfig>, options: WorkerOptions) -> IndexReport {
        let library = ReadOnlyLibrary::open(self.root()).unwrap();
        let mut writer = TextIndex::open_writer(&library).unwrap();
        let report = Worker::new(&library, &mut writer, renderer)
            .with_options(options)
            .run(&NoProgress, &AtomicBool::new(false))
            .unwrap();
        report
    }

    fn pass(&self) -> IndexReport {
        self.pass_with(Some(&renderer(self.tools.path())), WorkerOptions::default())
    }

    fn find_with(&self, q: &str, filter: ContentFilter) -> SearchResults {
        let library = ReadOnlyLibrary::open(self.root()).unwrap();
        let reader = index::open_for_search(&library).unwrap();
        index::search(
            &library,
            &reader,
            q,
            &SearchOptions {
                filter,
                ..SearchOptions::default()
            },
        )
        .unwrap()
    }

    fn find(&self, q: &str) -> SearchResults {
        self.find_with(q, ContentFilter::default())
    }

    /// `(hash, page, label)` of every page hit.
    fn cites(&self, q: &str) -> Vec<(ContentHash, u32, Option<String>)> {
        self.find(q)
            .books
            .iter()
            .flat_map(|b| &b.pages)
            .map(|p| {
                (
                    p.citation.hash,
                    p.citation.at.page.unwrap(),
                    p.citation.label.clone(),
                )
            })
            .collect()
    }

    fn calls(&self, rel: &str) -> usize {
        let mut path = self.root().join(rel).into_os_string();
        path.push(".calls");
        fs::read_to_string(PathBuf::from(path))
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }

    fn doc_gen(&self, hash: &ContentHash) -> Option<u32> {
        let library = ReadOnlyLibrary::open(self.root()).unwrap();
        let reader = TextIndex::open_reader(&library).unwrap()?;
        reader.doc(hash).unwrap().map(|d| d.gen)
    }
}

#[test]
fn a_phrase_only_in_the_supplement_cites_the_supplement_and_its_page() {
    let f = Fixture::new();
    let report = f.pass();
    assert_eq!(
        (report.indexed, report.pages, report.queued),
        (2, 6, 0),
        "{report:?}"
    );
    let found = f.find(&format!("\"{PHRASE}\""));
    assert_eq!(found.books.len(), 1);
    let book = &found.books[0];
    assert_eq!(book.item_uid, f.uid());
    assert_eq!(book.pages.len(), 1);
    let hit = &book.pages[0];
    assert_eq!(hit.citation.hash, f.supplement);
    assert_eq!(hit.citation.at.page, Some(2));
    // The fake helper labels pages i, ii, 1, 2, …
    assert_eq!(hit.citation.label.as_deref(), Some("1"));
    assert_eq!(
        hit.citation.cite,
        format!("b3:{}#p=2", f.supplement.to_hex())
    );
    assert_eq!(hit.path.as_deref(), Some(SUPPLEMENT));
    assert!(hit.snippet.contains(PHRASE), "{}", hit.snippet);
    assert!(!hit.online_only);
    // Words of the rulebook cite the rulebook.
    assert_eq!(
        f.cites("grappling"),
        vec![(f.rulebook, 1, Some("ii".into()))]
    );
    // The page's stored text, by citation.
    let library = ReadOnlyLibrary::open(f.root()).unwrap();
    let reader = index::open_for_search(&library).unwrap();
    let page = index::page(&library, &reader, &f.supplement, index::Locator::page(2))
        .unwrap()
        .unwrap();
    assert!(page.text.contains(PHRASE));
    assert_eq!(page.item_uid, Some(f.uid()));
    assert!(
        index::page(&library, &reader, &f.supplement, index::Locator::page(9))
            .unwrap()
            .is_none()
    );
    // A second pass has nothing to do.
    let again = f.pass();
    assert_eq!((again.indexed, again.queued), (0, 0));
    assert_eq!(f.calls(SUPPLEMENT), 1);
}

#[test]
fn renaming_and_moving_both_files_needs_no_re_read() {
    let mut f = Fixture::new();
    f.pass();
    let before = f.cites(&format!("\"{PHRASE}\""));
    fs::create_dir_all(f.root().join("Moved")).unwrap();
    fs::rename(
        f.root().join(RULEBOOK),
        f.root().join("Moved/Core Rules.pdf"),
    )
    .unwrap();
    fs::rename(f.root().join(SUPPLEMENT), f.root().join("Moved/Extra.pdf")).unwrap();
    f.scan();
    let report = f.pass();
    assert_eq!((report.indexed, report.orphaned), (0, 0), "{report:?}");
    assert_eq!(f.cites(&format!("\"{PHRASE}\"")), before);
    let found = f.find(PHRASE);
    assert_eq!(
        found.books[0].pages[0].path.as_deref(),
        Some("Moved/Extra.pdf")
    );
    assert_eq!(f.doc_gen(&f.supplement), Some(1));
}

#[test]
fn catalog_edits_change_the_filters_at_once_and_never_the_index() {
    let mut f = Fixture::new();
    f.pass();
    let uid = f.uid();
    let leaf = f
        .library
        .item_assign_path(&uid, &["D&D", "5e", "Core Rules"], Default::default())
        .unwrap()
        .unwrap();
    let tag = f.library.item_tag_add(&uid, "genre", "Fantasy").unwrap();
    let five_e = f
        .library
        .catalog()
        .node_resolve_path(&["D&D", "5e"])
        .unwrap()
        .unwrap();
    let written: i64 = {
        let library = ReadOnlyLibrary::open(f.root()).unwrap();
        let reader = TextIndex::open_reader(&library).unwrap().unwrap();
        reader.doc(&f.supplement).unwrap().unwrap().written_at
    };
    let by = |node: Option<i64>, tags: Vec<i64>| ContentFilter {
        items: ItemFilter {
            node,
            tags,
            ..ItemFilter::default()
        },
        ..ContentFilter::default()
    };
    let hits = |f: &Fixture, filter: ContentFilter| f.find_with(PHRASE, filter).books.len();
    assert_eq!(hits(&f, by(Some(five_e), vec![])), 1);
    assert_eq!(hits(&f, by(Some(leaf), vec![])), 1);
    assert_eq!(hits(&f, by(None, vec![tag.id])), 1);
    // A hierarchy rename: the filter follows (same node), no index change.
    f.library
        .catalog_mut()
        .node_rename(five_e, "Fifth Edition")
        .unwrap();
    assert_eq!(hits(&f, by(Some(five_e), vec![])), 1);
    let other = f
        .library
        .catalog_mut()
        .node_create("system", None, "Pathfinder", "confirmed")
        .unwrap();
    assert_eq!(hits(&f, by(Some(other), vec![])), 0);
    // The tag removed: the tag filter no longer finds it.
    f.library
        .catalog_mut()
        .item_tag_remove(&uid, tag.id)
        .unwrap();
    assert_eq!(hits(&f, by(None, vec![tag.id])), 0);
    // Reading status and file type.
    let reading = |status: &str| ContentFilter {
        reading: Some(status.into()),
        ..ContentFilter::default()
    };
    assert_eq!(hits(&f, reading("unmarked")), 1);
    f.library.catalog().reading_set(&uid, "read").unwrap();
    assert_eq!(hits(&f, reading("unmarked")), 0);
    assert_eq!(hits(&f, reading("read")), 1);
    let pdfs = ContentFilter {
        items: ItemFilter {
            formats: vec!["PDF".into()],
            ..ItemFilter::default()
        },
        ..ContentFilter::default()
    };
    assert_eq!(hits(&f, pdfs), 1);
    // "More in this book": restricted to the item.
    let only = ContentFilter {
        item_uids: vec![uid.clone()],
        ..ContentFilter::default()
    };
    assert_eq!(hits(&f, only), 1);
    // Nothing was written to the index.
    let library = ReadOnlyLibrary::open(f.root()).unwrap();
    let reader = TextIndex::open_reader(&library).unwrap().unwrap();
    let doc = reader.doc(&f.supplement).unwrap().unwrap();
    assert_eq!((doc.gen, doc.written_at), (1, written));
    let report = f.pass();
    assert_eq!(report.indexed, 0);
}

#[test]
fn replacing_the_supplement_replaces_its_text_and_refuses_unverified_reads() {
    let mut f = Fixture::new();
    // Replaced between scan and indexing (another size): refused, nothing stored.
    let v2 = pdf(&["New supplement.", "A sunken temple of the deep ones."]);
    write(f.root(), SUPPLEMENT, &v2);
    let report = f.pass();
    assert_eq!((report.indexed, report.changed), (1, 1), "{report:?}");
    assert_eq!(f.doc_gen(&f.supplement), None);
    assert!(f.find(PHRASE).books.is_empty());
    assert!(f.find("sunken temple").books.is_empty());
    // Refused until later (or until a scan queues what the file now holds).
    let again = f.pass();
    assert_eq!((again.indexed, again.changed, again.queued), (0, 0, 1));
    // The scan sees the new content: its own hash is indexed; the old one never was.
    f.scan();
    let v2_hash = ContentHash::from(blake3::hash(&v2));
    let report = f.pass();
    assert_eq!(report.indexed, 1, "{report:?}");
    assert_eq!(
        f.cites("sunken temple"),
        vec![(v2_hash, 1, Some("ii".into()))]
    );

    // Replaced after indexing: old text gone, new text found, no page twice.
    let v3 = pdf(&[
        "Third edition of the supplement.",
        "The obsidian gate opens.",
    ]);
    write(f.root(), SUPPLEMENT, &v3);
    f.scan();
    let v3_hash = ContentHash::from(blake3::hash(&v3));
    let report = f.pass();
    assert_eq!((report.indexed, report.orphaned), (1, 1), "{report:?}");
    assert!(f.find("sunken temple").books.is_empty());
    assert_eq!(
        f.cites("obsidian gate"),
        vec![(v3_hash, 1, Some("ii".into()))]
    );
    let all = f.cites("the");
    let mut unique = all.clone();
    unique.sort_by_key(|c| (c.0, c.1));
    unique.dedup();
    assert_eq!(all.len(), unique.len(), "no page twice: {all:?}");

    // Replaced between queueing and running, keeping size and mtime (only the re-hash
    // can tell): refused, nothing stored. A pass without a renderer queues it first.
    let v4 = pdf(&[
        "Fourth edition of the supplement.",
        "The basalt gate opens.",
    ]);
    write(f.root(), SUPPLEMENT, &v4);
    f.scan();
    let v4_hash = ContentHash::from(blake3::hash(&v4));
    let queued = f.pass_with(None, WorkerOptions::default());
    assert_eq!((queued.indexed, queued.waiting_for_renderer), (0, 1));
    let path = f.root().join(SUPPLEMENT);
    let mtime = fs::metadata(&path).unwrap().modified().unwrap();
    let swapped = pdf(&[
        "Fourth edition of the supplement.",
        "The marble gate opens.",
    ]);
    assert_eq!(swapped.len(), v4.len());
    fs::write(&path, &swapped).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let report = f.pass();
    assert_eq!((report.indexed, report.changed), (0, 1), "{report:?}");
    assert_eq!(f.doc_gen(&v4_hash), None);
    assert!(f.find("marble gate").books.is_empty());
    assert!(f.find("basalt gate").books.is_empty());
}

#[test]
fn missing_files_are_orphaned_then_purged() {
    let mut f = Fixture::new();
    f.pass();
    fs::remove_file(f.root().join(RULEBOOK)).unwrap();
    f.scan();
    let report = f.pass();
    assert_eq!((report.orphaned, report.purged), (1, 0), "{report:?}");
    // Not searchable from the moment it is orphaned, but its text is kept.
    assert!(f.find("grapple").books.is_empty());
    assert_eq!(f.doc_gen(&f.rulebook), Some(1));
    // Back within the retention period: searchable again, not re-read.
    write(
        f.root(),
        RULEBOOK,
        &pdf(&[
            "Contents and credits.",
            "You can grapple a creature that is no more than one size larger.",
            "The ice dragon lair is cold.",
        ]),
    );
    f.scan();
    let report = f.pass();
    assert_eq!((report.recovered, report.indexed), (1, 0), "{report:?}");
    assert_eq!(f.find("grapple").books.len(), 1);
    // Gone for longer than the retention period: purged.
    fs::remove_file(f.root().join(RULEBOOK)).unwrap();
    f.scan();
    f.pass();
    let report = f.pass_with(
        None,
        WorkerOptions {
            retention: Duration::ZERO,
            ..WorkerOptions::default()
        },
    );
    assert_eq!(report.purged, 1, "{report:?}");
    assert_eq!(f.doc_gen(&f.rulebook), None);
    let library = ReadOnlyLibrary::open(f.root()).unwrap();
    let status = index::status(&library).unwrap();
    assert_eq!((status.documents, status.orphans), (1, 0), "{status:?}");
}

#[test]
fn search_works_while_the_library_and_the_index_are_being_written() {
    let mut f = Fixture::new();
    f.pass();
    let library = ReadOnlyLibrary::open(f.root()).unwrap();
    let writer = TextIndex::open_writer(&library).unwrap();
    // Another writer is refused; readers are not.
    assert!(matches!(
        TextIndex::open_writer(&library),
        Err(archivist_core::Error::IndexBusy(_))
    ));
    assert_eq!(f.find(PHRASE).books.len(), 1);
    // The library writer commits meanwhile; search sees it.
    f.scan();
    f.library.ensure_owner().unwrap();
    assert_eq!(f.find(PHRASE).books.len(), 1);
    drop(writer);
}

#[test]
fn a_file_evicted_to_the_cloud_is_skipped_never_read_and_indexed_once_local() {
    let f = Fixture::new();
    let path = f.root().join(SUPPLEMENT);
    let away = f.root().join("away.bin");
    fs::rename(&path, &away).unwrap();
    let stub = archivist_core::cloud::icloud_stub(&path).unwrap();
    fs::write(&stub, b"stub").unwrap();
    let report = f.pass();
    assert_eq!(
        (report.indexed, report.not_local, report.queued),
        (1, 1, 1),
        "{report:?}"
    );
    assert_eq!(f.calls(SUPPLEMENT), 0, "the helper never got the file");
    assert!(!path.exists(), "nothing was downloaded");
    assert!(f.find(PHRASE).books.is_empty());
    // Local again (same stat, no rescan): indexed.
    fs::remove_file(&stub).unwrap();
    fs::rename(&away, &path).unwrap();
    let report = f.pass();
    assert_eq!((report.indexed, report.queued), (1, 0), "{report:?}");
    assert_eq!(f.find(PHRASE).books.len(), 1);
}

#[test]
fn helper_outcomes_without_a_renderer_declined_and_crashed() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    write(dir.path(), "a-encrypted.pdf", &pdf(&["secret"]));
    write(dir.path(), "b-crash.pdf", &pdf(&["boom"]));
    write(dir.path(), "c-fine.pdf", &pdf(&["fine words here"]));
    let mut library = Library::create(dir.path(), "Outcomes", "ttrpg").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let reader = ReadOnlyLibrary::open(dir.path()).unwrap();
    let run = |renderer: Option<&RenderConfig>| {
        let mut writer = TextIndex::open_writer(&reader).unwrap();
        let report = Worker::new(&reader, &mut writer, renderer)
            .run(&NoProgress, &AtomicBool::new(false))
            .unwrap();
        report
    };
    // No renderer: PDFs stay queued, nothing is recorded.
    let report = run(None);
    assert_eq!(
        (report.indexed, report.waiting_for_renderer, report.queued),
        (0, 3, 3)
    );
    let config = renderer(tools.path());
    let report = run(Some(&config));
    assert_eq!(
        (
            report.indexed,
            report.declined,
            report.crashed,
            report.queued
        ),
        (1, 1, 1, 0),
        "{report:?}"
    );
    // Recorded outcomes are not retried until TEXT_VERSION changes.
    let report = run(Some(&config));
    assert_eq!((report.indexed, report.declined, report.crashed), (0, 0, 0));
    let status = index::status(&reader).unwrap();
    assert_eq!(status.outcomes.get("declined"), Some(&1));
    assert_eq!(status.outcomes.get("crashed"), Some(&1));
    assert_eq!((status.eligible, status.indexed), (3, 1));
}

#[test]
fn the_index_folder_follows_a_moved_library_and_a_copy_gets_its_own() {
    archivist_core::home::isolate_for_tests();
    let parent = tempfile::tempdir().unwrap();
    let a = parent.path().join("A");
    fs::create_dir_all(&a).unwrap();
    drop(Library::create(&a, "Lib", "ttrpg").unwrap());
    let id = ReadOnlyLibrary::open(&a).unwrap().id().to_owned();
    let first = index::index_folder(&id, &a, true).unwrap();
    assert_eq!(first.copy_of, None);
    // Moved: same folder.
    let b = parent.path().join("B");
    fs::rename(&a, &b).unwrap();
    let moved = index::index_folder(&id, &b, true).unwrap();
    assert_eq!(
        (moved.path.clone(), moved.copy_of.clone()),
        (first.path.clone(), None)
    );
    // Copied (both exist with the same id): the copy gets its own folder.
    let c = parent.path().join("C");
    fs::create_dir_all(c.join(".archivist")).unwrap();
    fs::copy(
        b.join(".archivist/library.toml"),
        c.join(".archivist/library.toml"),
    )
    .unwrap();
    let copy = index::index_folder(&id, &c, true).unwrap();
    assert_ne!(copy.path, first.path);
    assert!(copy.copy_of.is_some());
    // The switch is per library and root, on this computer.
    assert!(!index::switch(&id, &b).enabled);
    index::set_switch(
        &id,
        &b,
        index::Switch {
            enabled: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(index::switch(&id, &b).enabled);
    assert!(!index::switch(&id, &c).enabled);
}

/// Words for synthetic pages: deterministic, a few thousand distinct ones.
fn word(n: u64) -> String {
    const SYL: [&str; 16] = [
        "ka", "lo", "mi", "ra", "tun", "vel", "dor", "esh", "gri", "pha", "zu", "nor", "ith",
        "sar", "bel", "quo",
    ];
    let mut n = n;
    let mut w = String::new();
    for _ in 0..3 {
        w.push_str(SYL[(n % 16) as usize]);
        n /= 16;
    }
    w
}

/// Latency sanity check on a few thousand synthetic pages (debug build, so generous):
/// 2–3 word queries with the library-wide hash filter and phrase queries.
#[test]
fn latency_on_a_few_thousand_pages() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let mut seed: u64 = 0x5EED;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for book in 0..20 {
        let pages: Vec<String> = (0..200)
            .map(|_| {
                (0..60)
                    .map(|_| {
                        // Skewed: a few very common words, a long tail.
                        let r = next();
                        word(if r % 4 == 0 {
                            (r >> 8) % 20
                        } else {
                            (r >> 8) % 4000
                        })
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        let refs: Vec<&str> = pages.iter().map(String::as_str).collect();
        write(dir.path(), &format!("Book {book:02}.pdf"), &pdf(&refs));
    }
    let mut library = Library::create(dir.path(), "Big", "ttrpg").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let reader = ReadOnlyLibrary::open(dir.path()).unwrap();
    let config = renderer(tools.path());
    let started = Instant::now();
    let report = {
        let mut writer = TextIndex::open_writer(&reader).unwrap();
        let report = Worker::new(&reader, &mut writer, Some(&config))
            .run(&NoProgress, &AtomicBool::new(false))
            .unwrap();
        report
    };
    eprintln!("indexed {} pages in {:?}", report.pages, started.elapsed());
    assert_eq!(report.pages, 4000);
    let index = index::open_for_search(&reader).unwrap();
    let mut times = Vec::new();
    let mut answered = 0;
    for i in 0..30u64 {
        let q = match i % 3 {
            0 => format!("{} {}", word(i % 20), word(100 + i * 7)),
            1 => format!("{} {} {}", word(i % 20), word((i + 1) % 20), word(200 + i)),
            _ => format!("\"{} {}\"", word(i % 20), word((i + 3) % 20)),
        };
        let t = Instant::now();
        let found = index::search(&reader, &index, &q, &SearchOptions::default()).unwrap();
        times.push(t.elapsed());
        assert!(found.books.len() <= 50);
        answered += usize::from(!found.books.is_empty());
    }
    assert!(answered >= 20, "only {answered} queries found something");
    times.sort();
    let p95 = times[times.len() * 95 / 100];
    eprintln!("search p50 {:?}, p95 {:?}", times[times.len() / 2], p95);
    assert!(p95 < Duration::from_millis(1500), "p95 {p95:?}");
}
