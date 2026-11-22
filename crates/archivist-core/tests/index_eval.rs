//! The evaluation set of search inside books (`docs/indexing.md` §3.1, §9 phase 1b): a
//! small corpus built here, licence-clean (every word written for this test), with
//! known query → page / section answers. It runs with `cargo test`, so CI covers it.
//!
//! - **PDFs** go through the fake PDF helper (`tests/support/fake_render.rs`: a file's
//!   `%%page <text>` lines are its pages, `\n` a line break; `%%outline` lines its
//!   outline), so the clean-up rules see real multi-line pages: a running head and a
//!   page number on every page, a storefront watermark at the foot of every page, a word
//!   split at a line end, a compound split at a line end, a ligature, a garbage page.
//! - **EPUBs** are built in memory (XHTML chapters in a ZIP), and a **plain-text** file.
//!
//! Every case is checked on its own, and recall@3 over all positive cases must be 1.

use archivist_core::{
    index::{
        self, IndexProgress, IndexReport, IndexSink, Locator, SearchOptions, SearchResults,
        TextIndex, Worker,
    },
    ContentHash, Library, NoProgress, ReadOnlyLibrary, RenderConfig,
};
use std::{
    fs,
    io::Write,
    path::Path,
    sync::{atomic::AtomicBool, Mutex},
};

const WATERMARK: &str = "Jane Doe <jane.doe@example.com> Order #4417215";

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

/// A "PDF" for the fake helper: pages (lines joined with `\n`) and outline entries
/// `(depth, page, title)`.
fn pdf(pages: &[Vec<String>], outline: &[(u32, u32, &str)]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    for page in pages {
        out.extend_from_slice(format!("%%page {}\n", page.join("\\n")).as_bytes());
    }
    for (depth, page, title) in outline {
        out.extend_from_slice(format!("%%outline {depth} {page} {title}\n").as_bytes());
    }
    out
}

/// An EPUB with these chapters `(file name, XHTML body)`, in spine order.
fn epub(title: &str, chapters: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated = zip::write::SimpleFileOptions::default();
    zip.start_file("mimetype", stored).unwrap();
    zip.write_all(b"application/epub+zip").unwrap();
    zip.start_file("META-INF/container.xml", deflated).unwrap();
    zip.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
    let items: String = chapters
        .iter()
        .enumerate()
        .map(|(i, (name, _))| {
            format!(r#"<item id="c{i}" href="{name}" media-type="application/xhtml+xml"/>"#)
        })
        .collect();
    let refs: String = (0..chapters.len())
        .map(|i| format!(r#"<itemref idref="c{i}"/>"#))
        .collect();
    zip.start_file("OEBPS/content.opf", deflated).unwrap();
    zip.write_all(format!(r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{title}</dc:title><dc:language>en</dc:language></metadata><manifest>{items}</manifest><spine>{refs}</spine></package>"#).as_bytes()).unwrap();
    for (name, body) in chapters {
        zip.start_file(format!("OEBPS/{name}"), deflated).unwrap();
        zip.write_all(xhtml(body).as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn xhtml(body: &str) -> String {
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>Chapter</title><style>p {{ margin: 0 }}</style></head>\n<body>{body}</body></html>")
}

/// The text content of a chapter body as the reader counts it (text under `<body>`,
/// tags left out; the bodies here use no entities, scripts or styles), as UTF-16.
fn text_content(body: &str) -> Vec<u16> {
    let mut out = String::new();
    let mut in_tag = false;
    for c in body.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.encode_utf16().collect()
}

/// Prose that differs from page to page, as real pages do.
fn prose(n: usize) -> Vec<String> {
    const S: [&str; 10] = [
        "Travel across the northern wastes takes many days.",
        "Merchants in the river towns trade salt for furs.",
        "Each camp needs a watch through the long night.",
        "Storms come down from the mountains without warning.",
        "The old roads are marked by cairns of grey stone.",
        "Wolves follow the herds when the snow is deep.",
        "A traveller who rests by day loses the trail.",
        "Fresh water is scarce once the lakes have frozen.",
        "Guides charge a silver coin for each day of the trip.",
        "Nobody crosses the pass after the first snowfall.",
    ];
    vec![
        S[n % 10].to_owned(),
        S[(n + 3) % 10].to_owned(),
        S[(n + 7) % 10].to_owned(),
    ]
}

/// The rulebook: a running head and a page number on every page, a storefront watermark
/// at the foot of every page, and the special pages below.
fn rulebook() -> Vec<u8> {
    let special: [Vec<&str>; 8] = [
        vec!["Credits and thanks to the play testers."],
        vec!["How to use this book with your group."],
        vec!["Combat happens in rounds of six seconds."],
        // A word split at a line end (and the outline makes this page "Combat › Grappling").
        vec!["Instead of an attack you can try to grap-", "ple a creature of your size."],
        // A ligature, as some PDFs give it.
        vec!["The \u{FB01}reball spell fills a sphere with flame."],
        // A compound split at a line end, in a book that writes "half-orc" elsewhere.
        vec!["The ranger is a half-", "orc from the eastern hills."],
        vec!["Every half-orc ranger knows the wild paths; a half-orc tracker too."],
        // A garbage text layer (broken font encoding), with the word in it as well.
        vec![
            "\u{E011}\u{E012}\u{E013} \u{E014}\u{E015} fireball \u{E016}\u{E017}\u{E018}\u{E019} \u{E01A}\u{E01B}\u{E01C} \u{E01D}\u{E01E}\u{E01F}\u{E020} \u{E021}\u{E022}\u{E023}\u{E024}\u{E025} \u{E026}\u{E027}\u{E028}\u{E029}\u{E02A}\u{E02B} \u{E02C}\u{E02D}\u{E02E}\u{E02F}\u{E030}\u{E031}\u{E032} \u{E033}\u{E034}\u{E035}\u{E036}\u{E037}",
        ],
    ];
    let pages: Vec<Vec<String>> = special
        .iter()
        .enumerate()
        .map(|(n, lines)| {
            let mut page = vec!["Player's Guide to the North".to_owned()];
            if n == 7 {
                page.extend(lines.iter().map(|l| (*l).to_owned()));
            } else {
                page.extend(prose(n));
                page.extend(lines.iter().map(|l| (*l).to_owned()));
                page.push(prose(n + 1)[0].clone());
            }
            page.push(WATERMARK.to_owned());
            page.push((n + 1).to_string());
            page
        })
        .collect();
    pdf(
        &pages,
        &[
            (0, 0, "Introduction"),
            (0, 2, "Combat"),
            (1, 3, "Grappling"),
            (0, 4, "Magic"),
            (0, 5, "Peoples"),
        ],
    )
}

const CHAPTER_ONE: &str = "<h1>The Village</h1>\n<p>Snow had fallen all week on the roofs of the village.</p>\n<p>The miller's daughter kept the fire going.</p>";
const CHAPTER_TWO: &str = "<h1>The Glacier</h1>\n<p>Rain drummed on the skylight of the hut.</p>\n<p>Far below, the ice dragon sleeps beneath the glacier, dreaming of summer.</p>";
const CHAPTER_THREE: &str =
    "<h1>Spring</h1>\n<p>When the thaw came, the river carried the bridge away.</p>";

struct Corpus {
    _dir: tempfile::TempDir,
    tools: tempfile::TempDir,
    root: std::path::PathBuf,
    rulebook: ContentHash,
    novel: ContentHash,
    notes: ContentHash,
    _library: Library,
}

fn corpus() -> Corpus {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let rulebook = write(&root, "Rules/Players Guide.pdf", &rulebook());
    let novel = write(
        &root,
        "Fiction/The Glacier.epub",
        &epub(
            "The Glacier",
            &[
                ("one.xhtml", CHAPTER_ONE),
                ("two.xhtml", CHAPTER_TWO),
                ("three.xhtml", CHAPTER_THREE),
            ],
        ),
    );
    let notes = write(
        &root,
        "Notes/Session notes.txt",
        "Session one\n\nThe party met the lighthouse keeper at dusk.\n\nSession two\n\nThey sailed past the reef of bones.\n".as_bytes(),
    );
    // Plain-text files are not in a preset's extensions: this library adds them.
    drop(Library::create(&root, "Eval", "ttrpg").unwrap());
    let toml = root.join(".archivist").join("library.toml");
    let config = fs::read_to_string(&toml).unwrap();
    let config = config.replacen("extensions = [", "extensions = [\"txt\", ", 1);
    assert!(config.contains("\"txt\""), "{config}");
    fs::write(&toml, config).unwrap();
    let mut library = Library::open(&root).unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    Corpus {
        _dir: dir,
        tools: tempfile::tempdir().unwrap(),
        root,
        rulebook,
        novel,
        notes,
        _library: library,
    }
}

impl Corpus {
    fn pass(&self, renderer: Option<&RenderConfig>) -> IndexReport {
        let library = ReadOnlyLibrary::open(&self.root).unwrap();
        let mut writer = TextIndex::open_writer(&library).unwrap();
        let report = Worker::new(&library, &mut writer, renderer)
            .run(&NoProgress, &AtomicBool::new(false))
            .unwrap();
        report
    }

    fn find(&self, q: &str) -> SearchResults {
        let library = ReadOnlyLibrary::open(&self.root).unwrap();
        let reader = index::open_for_search(&library).unwrap();
        index::search(&library, &reader, q, &SearchOptions::default()).unwrap()
    }

    /// `(hash, locator, snippet)` of every hit, best first.
    fn hits(&self, q: &str) -> Vec<(ContentHash, Locator, String)> {
        self.find(q)
            .books
            .iter()
            .flat_map(|b| &b.pages)
            .map(|p| (p.citation.hash, p.citation.at, p.snippet.clone()))
            .collect()
    }

    fn pages(&self, q: &str, hash: &ContentHash) -> Vec<u32> {
        self.hits(q)
            .iter()
            .filter(|(h, _, _)| h == hash)
            .filter_map(|(_, at, _)| at.page)
            .collect()
    }
}

#[test]
fn the_evaluation_set() {
    let c = corpus();
    // Without a renderer EPUBs and text files are indexed; the PDF waits (never failed).
    let report = c.pass(None);
    assert_eq!(
        (report.indexed, report.waiting_for_renderer, report.queued),
        (2, 1, 1),
        "{report:?}"
    );
    assert!(!c.hits("ice dragon").is_empty());
    assert!(c.hits("grapple").is_empty());
    let report = c.pass(Some(&renderer(c.tools.path())));
    assert_eq!((report.indexed, report.queued), (1, 0), "{report:?}");

    // Known questions → the page or section that answers them.
    let cases: Vec<(&str, ContentHash, Locator)> = vec![
        ("grapple a creature", c.rulebook, Locator::page(3)),
        ("fireball sphere", c.rulebook, Locator::page(4)),
        ("\"half orc\" ranger eastern", c.rulebook, Locator::page(5)),
        ("rounds seconds", c.rulebook, Locator::page(2)),
        ("play testers", c.rulebook, Locator::page(0)),
        ("ice dragon glacier", c.novel, Locator::text(1, 0)),
        ("miller daughter", c.novel, Locator::text(0, 0)),
        ("thaw bridge", c.novel, Locator::text(2, 0)),
        ("lighthouse keeper", c.notes, Locator::text(0, 0)),
    ];
    let mut found = 0;
    for (q, hash, at) in &cases {
        let hits = c.hits(q);
        let top: Vec<_> = hits.iter().take(3).collect();
        let ok = top
            .iter()
            .any(|(h, a, _)| h == hash && a.page == at.page && a.spine == at.spine);
        assert!(ok, "{q}: {hits:?}");
        found += usize::from(ok);
    }
    assert_eq!(found, cases.len(), "recall@3");

    // Hyphenation: the split word is found, and only on its page.
    assert_eq!(c.pages("grapple", &c.rulebook), vec![3]);
    // The compound keeps its hyphen (the book writes "half-orc"): no "halforc".
    assert!(c.hits("halforc").is_empty());
    assert_eq!(c.pages("\"half orc\"", &c.rulebook).len(), 2);
    // Ligature: "ﬁreball" is found as "fireball"; the poor page (also with the word)
    // ranks below it.
    assert_eq!(c.pages("fireball", &c.rulebook), vec![4, 7]);
    // Running head: "Player's Guide to the North" on every page is not a hit on every
    // page; "Guides" in one page's prose still is (stemmed).
    let north = c.pages("north", &c.rulebook);
    assert!(
        north.len() <= 2,
        "the running head made every page a hit: {north:?}"
    );
    assert!(c.hits("player").iter().all(|(h, _, _)| *h != c.rulebook));
    // Page numbers are running footers: "5" is not a hit on page 4 (the 5th page).
    assert!(c.pages("5", &c.rulebook).is_empty());
    // Watermark: never a hit, never in a snippet, never in the stored text.
    for q in ["jane", "doe", "example", "4417215", "order"] {
        assert!(c.hits(q).is_empty(), "{q}");
    }
    for q in ["grapple", "fireball", "ranger", "travel", "combat"] {
        for (_, _, snippet) in c.hits(q) {
            assert!(
                !snippet.contains("Jane") && !snippet.contains("4417215"),
                "{snippet}"
            );
        }
    }
    let library = ReadOnlyLibrary::open(&c.root).unwrap();
    let reader = index::open_for_search(&library).unwrap();
    for n in 0..8 {
        let page = index::page(&library, &reader, &c.rulebook, Locator::page(n))
            .unwrap()
            .unwrap();
        assert!(!page.text.contains("Jane"), "{}", page.text);
        // The running head stays in the stored text.
        assert!(page.text.contains("Player's Guide to the North"));
    }
    // The heading: page 3 has no "grappling" in its text but its outline path does.
    let grappling = c.hits("grappling");
    assert_eq!(grappling[0].1, Locator::page(3), "{grappling:?}");
    let hit = &c.find("grappling").books[0].pages[0];
    assert_eq!(hit.heading.as_deref(), Some("Combat › Grappling"));
    let status = index::status(&library).unwrap();
    assert_eq!((status.eligible, status.indexed), (3, 3));
}

#[test]
fn epub_hits_cite_the_spine_document_and_the_offset_in_its_text() {
    let c = corpus();
    c.pass(None);
    let hits = c.hits("\"ice dragon\"");
    assert_eq!(hits.len(), 1, "{hits:?}");
    let (hash, at, snippet) = &hits[0];
    assert_eq!(*hash, c.novel);
    assert!(snippet.contains("ice dragon"));
    assert_eq!((at.page, at.spine), (None, Some(1)));
    // The section's range in the spine document's text content holds the phrase.
    let library = ReadOnlyLibrary::open(&c.root).unwrap();
    let reader = index::open_for_search(&library).unwrap();
    let page = index::page(&library, &reader, &c.novel, *at)
        .unwrap()
        .unwrap();
    assert_eq!(page.citation.at, *at);
    assert_eq!(
        page.citation.cite,
        format!("{}#spine=1&char={}", c.novel, at.offset.unwrap())
    );
    let content = text_content(CHAPTER_TWO);
    let unit = reader
        .unit_at(&c.novel, 1, at.offset.unwrap())
        .unwrap()
        .unwrap();
    let (from, to) = (
        unit.char_from.unwrap() as usize,
        unit.char_to.unwrap() as usize,
    );
    let covered = String::from_utf16(&content[from..to]).unwrap();
    assert!(covered.contains("the ice dragon sleeps"), "{covered:?}");
    assert!(covered.starts_with("The Glacier"), "{covered:?}");
    assert_eq!(unit.heading.as_deref(), Some("The Glacier"));
    // A citation's offset anywhere inside the section resolves to it.
    let phrase = String::from_utf16(&content)
        .unwrap()
        .find("ice dragon")
        .unwrap() as u32;
    let inside = index::page(&library, &reader, &c.novel, Locator::text(1, phrase))
        .unwrap()
        .unwrap();
    assert!(inside.text.contains("ice dragon"));
    assert_eq!(
        index::parse_citation(&inside.citation.cite).map(|(_, at)| at),
        Some(inside.citation.at)
    );
    // The outline of the EPUB: its chapter headings.
    let outline = reader.outline(&c.novel).unwrap();
    let titles: Vec<&str> = outline.iter().map(|(_, t, _)| t.as_str()).collect();
    assert_eq!(titles, ["The Village", "The Glacier", "Spring"]);
    // The plain-text file is spine 0 with offsets into its text.
    let notes = c.hits("reef bones");
    assert_eq!(notes[0].0, c.notes);
    let at = notes[0].1;
    assert_eq!(at.spine, Some(0));
    let text = "Session one\n\nThe party met the lighthouse keeper at dusk.\n\nSession two\n\nThey sailed past the reef of bones.\n";
    assert!(
        text[at.offset.unwrap() as usize..].contains("They sailed"),
        "{at:?}"
    );
}

#[derive(Default)]
struct Order(Mutex<Vec<String>>);

impl IndexSink for Order {
    fn progress(&self, update: IndexProgress) {
        if let Some(path) = update.current_path {
            self.0.lock().unwrap().push(path);
        }
    }
}

#[test]
fn recently_opened_books_are_read_first_then_small_ones() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let small = |title: &str| epub(title, &[("a.xhtml", "<p>small</p>")]);
    let big = |title: &str| {
        let filler: String = (0..6000)
            .map(|i| format!("w{} ", i * 7919 % 10007))
            .collect();
        epub(title, &[("a.xhtml", &format!("<p>{filler}</p>"))])
    };
    write(dir.path(), "Big Opened.epub", &big("Big Opened"));
    write(dir.path(), "Big Other.epub", &big("Big Other"));
    write(dir.path(), "Small.epub", &small("Small"));
    let mut library = Library::create(dir.path(), "Order", "books").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let hash = ContentHash::from(blake3::hash(&big("Big Opened")));
    let uid = library.catalog().item_uid_by_hash(&hash).unwrap().unwrap();
    library
        .catalog()
        .reading_progress_save(
            &uid,
            &archivist_core::catalog::ReadingUpdate {
                position: "epubcfi(/6/2)".into(),
                page: None,
                pages: None,
                fraction: 0.1,
                finished: false,
            },
        )
        .unwrap();
    let reader = ReadOnlyLibrary::open(dir.path()).unwrap();
    let mut writer = TextIndex::open_writer(&reader).unwrap();
    let order = Order::default();
    let report = Worker::new(&reader, &mut writer, None)
        .run(&order, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(report.indexed, 3);
    let seen = order.0.into_inner().unwrap();
    assert_eq!(seen, ["Big Opened", "Small", "Big Other"], "{seen:?}");
}

#[test]
fn an_epub_that_stopped_the_process_while_read_alone_is_recorded_not_retried() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let bytes = epub("Book", &[("a.xhtml", "<p>Words of a book.</p>")]);
    let hash = write(dir.path(), "Book.epub", &bytes);
    let mut library = Library::create(dir.path(), "Crash", "books").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let reader = ReadOnlyLibrary::open(dir.path()).unwrap();
    // A marker left by a solo attempt at this TEXT_VERSION that never finished.
    let folder = index::index_folder(reader.id(), reader.root(), true).unwrap();
    let marker = folder
        .path
        .join("attempts")
        .join(format!("{}.attempt", hash.to_hex()));
    fs::create_dir_all(marker.parent().unwrap()).unwrap();
    fs::write(&marker, format!("{} solo", index::TEXT_VERSION)).unwrap();
    let mut writer = TextIndex::open_writer(&reader).unwrap();
    let report = Worker::new(&reader, &mut writer, None)
        .run(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(
        (report.indexed, report.crashed, report.queued),
        (0, 1, 0),
        "{report:?}"
    );
    assert!(
        !marker.exists(),
        "the marker goes once the outcome is recorded"
    );
    let report = Worker::new(&reader, &mut writer, None)
        .run(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!((report.indexed, report.crashed), (0, 0));
    drop(writer);
    let status = index::status(&reader).unwrap();
    assert_eq!(status.outcomes.get("crashed"), Some(&1));
}

#[test]
fn a_damaged_epub_is_declined() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "Broken.epub", b"PK\x03\x04 not really a zip");
    let mut library = Library::create(dir.path(), "Broken", "books").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let reader = ReadOnlyLibrary::open(dir.path()).unwrap();
    let mut writer = TextIndex::open_writer(&reader).unwrap();
    let report = Worker::new(&reader, &mut writer, None)
        .run(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    // Scanning may or may not call it an EPUB; when it does, it is declined.
    assert_eq!(report.indexed, 0, "{report:?}");
    assert_eq!(report.queued, 0, "{report:?}");
}
