//! End-to-end analysis on generated fixture libraries (design §6, milestone M2):
//! messy comics and TTRPG collections are scanned and analyzed, and the proposed
//! ontology and suggestions are checked against what a human would do.

use archivist_core::{
    catalog::{query::ItemList, ItemSummary},
    FilingMode, ItemFilter, Library, NoProgress, Suggestion, SuggestionFilter, TreeNode,
    HIGH_CONFIDENCE,
};
use lopdf::{dictionary, Document, Object, Stream};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::Write,
    path::Path,
    sync::atomic::AtomicBool,
};
use tempfile::TempDir;

/// What an item should end up as.
enum Expect {
    /// This path (node names joined by `/`), with high confidence.
    Confident(&'static str),
    /// Too little evidence: must stay below the bulk-accept threshold.
    Ambiguous,
}
use Expect::{Ambiguous, Confident};

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// Unique placeholder content (distinct hashes per path).
fn junk(rel: &str) -> Vec<u8> {
    format!("placeholder for {rel}").into_bytes()
}

fn cbz(comicinfo: Option<&str>, salt: &str) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut out);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("page001.jpg", options).unwrap();
        zip.write_all(salt.as_bytes()).unwrap();
        if let Some(xml) = comicinfo {
            zip.start_file("ComicInfo.xml", options).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    out.into_inner()
}

fn pdf(title: &str, subject: &str) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let content_id = doc.add_object(Stream::new(dictionary! {}, b"BT ET".to_vec()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages_id, "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(
            dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 },
        ),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let info_id = doc.add_object(dictionary! {
        "Title" => Object::string_literal(title),
        "Subject" => Object::string_literal(subject),
    });
    doc.trailer.set("Info", info_id);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

fn analyze(library: &mut Library) -> archivist_core::AnalyzeReport {
    let cancel = AtomicBool::new(false);
    let scan = library.scan(&NoProgress, &cancel).unwrap();
    assert!(scan.errors.is_empty(), "{:?}", scan.errors);
    library.analyze(&NoProgress, &cancel).unwrap()
}

fn all_suggestions(library: &Library) -> Vec<Suggestion> {
    let mut out = Vec::new();
    let mut cursor = None;
    loop {
        let page = library
            .catalog()
            .suggestions_list(&SuggestionFilter::default(), cursor.as_ref(), 7)
            .unwrap();
        out.extend(page.suggestions);
        match page.next {
            Some(next) => cursor = Some(next),
            None => return out,
        }
    }
}

fn path_of(s: &Suggestion) -> String {
    s.path
        .iter()
        .map(|n| n.name.as_str())
        .collect::<Vec<_>>()
        .join("/")
}

fn items(library: &Library) -> Vec<ItemSummary> {
    library
        .catalog()
        .items_query(&ItemFilter::default(), None, 1000)
        .unwrap()
        .items
}

/// Item uid holding the file at `rel`.
fn uid_of(library: &Library, rel: &str) -> String {
    for item in items(library) {
        let detail = library.catalog().item_get(&item.uid).unwrap().unwrap();
        if detail
            .blobs
            .iter()
            .any(|b| b.locations.iter().any(|l| l.path == rel))
        {
            return item.uid;
        }
    }
    panic!("no item holds {rel}");
}

fn flatten(nodes: &[TreeNode], prefix: &str, out: &mut Vec<(String, String, String)>) {
    for node in nodes {
        let path = if prefix.is_empty() {
            node.name.clone()
        } else {
            format!("{prefix}/{}", node.name)
        };
        out.push((node.type_id.clone(), path.clone(), node.status.clone()));
        flatten(&node.children, &path, out);
    }
}

fn tree_paths(library: &Library) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    flatten(&library.catalog().ontology_tree().unwrap(), "", &mut out);
    out
}

/// Check every expectation; returns (confident hits, confident total).
fn score(library: &Library, expected: &[(&str, Expect)]) -> (usize, usize) {
    let suggestions: HashMap<String, Suggestion> = all_suggestions(library)
        .into_iter()
        .map(|s| (s.uid.clone(), s))
        .collect();
    let mut hits = 0;
    let mut total = 0;
    let mut report = String::new();
    let mut ambiguous_failures = Vec::new();
    for (rel, expect) in expected {
        let uid = uid_of(library, rel);
        let s = suggestions.get(&uid);
        let (got, conf) = s.map_or((String::new(), 0.0), |s| (path_of(s), s.confidence));
        match expect {
            Confident(want) => {
                total += 1;
                let ok = got == *want && conf >= HIGH_CONFIDENCE;
                hits += usize::from(ok);
                if !ok {
                    report += &format!("  MISS {rel}: got {got:?} @ {conf:.2}, want {want:?}\n");
                }
            }
            Ambiguous => {
                if conf >= HIGH_CONFIDENCE {
                    ambiguous_failures.push(format!("{rel}: {got:?} @ {conf:.2}"));
                }
            }
        }
    }
    eprintln!("{hits}/{total} confident and correct\n{report}");
    assert!(
        ambiguous_failures.is_empty(),
        "ambiguous items got high confidence: {ambiguous_failures:#?}"
    );
    (hits, total)
}

// ---------------------------------------------------------------------------------
// Comics
// ---------------------------------------------------------------------------------

const COMICS: &[(&str, Expect)] = &[
    // Organized: Publisher/Series/…
    (
        "Marvel/Daredevil/Daredevil v01 (2019) (Digital) (Zone-Empire).cbz",
        Confident("Marvel/Daredevil"),
    ),
    (
        "Marvel/Daredevil/Daredevil v02 (2019) (Digital) (Zone-Empire).cbz",
        Confident("Marvel/Daredevil"),
    ),
    (
        "Marvel/Daredevil/Daredevil v03 (2020) (Digital) (Zone-Empire).cbz",
        Confident("Marvel/Daredevil"),
    ),
    (
        "Marvel/Hawkeye/Hawkeye v01 - My Life as a Weapon (2013).cbz",
        Confident("Marvel/Hawkeye"),
    ),
    (
        "Marvel/Hawkeye/Hawkeye v02 - Little Hits (2013).cbz",
        Confident("Marvel/Hawkeye"),
    ),
    (
        "DC Comics/Batman/Batman v01 - The Court of Owls (2012).cbz",
        Confident("DC/Batman"),
    ),
    (
        "DC/Batman/Batman v02 - The City of Owls (2013).cbz",
        Confident("DC/Batman"),
    ),
    (
        "DC/Sandman/Sandman v01 - Preludes & Nocturnes.cbz",
        Confident("DC/Sandman"),
    ),
    ("Image/Saga/Saga v01 (2012).cbz", Confident("Image/Saga")),
    ("Image/Saga/Saga v02 (2013).cbz", Confident("Image/Saga")),
    (
        "Image/Paper Girls/Paper Girls v01 (2016).cbz",
        Confident("Image/Paper Girls"),
    ),
    (
        "Dark Horse/Hellboy/Hellboy v01 - Seed of Destruction (1994).cbz",
        Confident("Dark Horse/Hellboy"),
    ),
    (
        "Dark Horse/Hellboy/Hellboy v02 - Wake the Devil (1997).cbz",
        Confident("Dark Horse/Hellboy"),
    ),
    (
        "Comics/Boom! Studios/Lumberjanes/Lumberjanes v01 (2015).cbz",
        Confident("Boom! Studios/Lumberjanes"),
    ),
    (
        "Comics/Boom! Studios/Lumberjanes/Lumberjanes v02 (2015).cbz",
        Confident("Boom! Studios/Lumberjanes"),
    ),
    (
        "IDW Publishing/Locke & Key/Locke & Key v01 - Welcome to Lovecraft.cbz",
        Confident("IDW/Locke & Key"),
    ),
    // Flat downloads of series known from the organized part.
    (
        "Downloads/Saga v03 (2014) (Digital) (Zone-Empire).cbz",
        Confident("Image/Saga"),
    ),
    (
        "Downloads/Saga_v04_(2015)_(digital)_(Minutemen-Slayer).cbz",
        Confident("Image/Saga"),
    ),
    (
        "Downloads/Daredevil v04 (2020) (Digital) (Zone-Empire).cbz",
        Confident("Marvel/Daredevil"),
    ),
    (
        "Downloads/Paper Girls v02 (2016) (Digital).cbz",
        Confident("Image/Paper Girls"),
    ),
    (
        "Downloads/Batman v03 - Death of the Family (2013) (Digital).cbz",
        Confident("DC/Batman"),
    ),
    (
        "Downloads/Hellboy v03 - The Chained Coffin (1998).cbz",
        Confident("Dark Horse/Hellboy"),
    ),
    (
        "Downloads/Hawkeye v03 (2014) (Digital).cbz",
        Confident("Marvel/Hawkeye"),
    ),
    (
        "Downloads/Lumberjanes v03.cbz",
        Confident("Boom! Studios/Lumberjanes"),
    ),
    (
        "Downloads/Locke.and.Key.v02.Head.Games.cbz",
        Confident("IDW/Locke & Key"),
    ),
    // Embedded ComicInfo.
    ("Downloads/twd_001.cbz", Confident("Image/The Walking Dead")),
    ("Downloads/twd_002.cbz", Confident("Image/The Walking Dead")),
    ("Downloads/inv-1.cbz", Confident("Image/Invincible")),
    ("Downloads/bpr.cbz", Confident("Dark Horse/B.P.R.D.")),
    // Unknown publishers / no information.
    ("Downloads/Monstress v01 (2016) (Digital).cbz", Ambiguous),
    ("Downloads/Some Random Comic v01.cbz", Ambiguous),
    ("Downloads/scan_0042.cbz", Ambiguous),
    (
        "Downloads/Ms. Marvel v01 - No Normal (2014) (Digital).cbz",
        Ambiguous,
    ),
    ("New Folder/Untitled.cbz", Ambiguous),
];

/// Extra files that must be grouped as alternative formats of an item above.
const COMIC_ALT_FORMATS: &[(&str, &str)] = &[
    (
        "Image/Saga/Saga v01 (2012).pdf",
        "Image/Saga/Saga v01 (2012).cbz",
    ),
    (
        "Marvel/Daredevil/Daredevil v02 (2019) (Digital).pdf",
        "Marvel/Daredevil/Daredevil v02 (2019) (Digital) (Zone-Empire).cbz",
    ),
];

fn comicinfo(series: &str, publisher: &str, number: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?><ComicInfo><Series>{series}</Series><Number>{number}</Number>\
         <Publisher>{publisher}</Publisher><Year>2003</Year></ComicInfo>"
    )
}

fn comics_library() -> (TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let infos: HashMap<&str, String> = [
        (
            "Downloads/twd_001.cbz",
            comicinfo("The Walking Dead", "Image Comics", "1"),
        ),
        (
            "Downloads/twd_002.cbz",
            comicinfo("Walking Dead", "Image", "2"),
        ),
        ("Downloads/inv-1.cbz", comicinfo("Invincible", "Image", "1")),
        (
            "Downloads/bpr.cbz",
            comicinfo("B.P.R.D.", "Dark Horse Comics", "1"),
        ),
    ]
    .into_iter()
    .collect();
    for (rel, _) in COMICS {
        write(root, rel, &cbz(infos.get(rel).map(String::as_str), rel));
    }
    for (rel, _) in COMIC_ALT_FORMATS {
        write(root, rel, &junk(rel));
    }
    let library = Library::create(root, "Comics", "comics").unwrap();
    (dir, library)
}

#[test]
fn comics_fixture() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut library) = comics_library();
    let report = analyze(&mut library);
    assert!(!report.cancelled);
    assert_eq!(report.joined, COMIC_ALT_FORMATS.len());
    assert_eq!(report.items, COMICS.len());

    let (hits, total) = score(&library, COMICS);
    assert!(
        hits * 100 >= total * 85,
        "only {hits}/{total} comics confidently correct"
    );

    // Publishers are deduplicated across aliases ("DC" and "DC Comics").
    let tree = tree_paths(&library);
    let publishers: Vec<&str> = tree
        .iter()
        .filter(|(t, ..)| t == "publisher")
        .map(|(_, p, _)| p.as_str())
        .collect();
    for want in [
        "Marvel",
        "DC",
        "Image",
        "Dark Horse",
        "Boom! Studios",
        "IDW",
    ] {
        assert_eq!(
            publishers.iter().filter(|p| **p == want).count(),
            1,
            "{want} in {publishers:?}"
        );
    }
    assert!(!publishers.contains(&"DC Comics"));
    // Unused seed publishers stay invisible.
    assert!(!publishers.contains(&"Kodansha"), "{publishers:?}");
    let walking_dead = tree
        .iter()
        .filter(|(t, p, _)| t == "series" && p.ends_with("Walking Dead"))
        .count();
    assert_eq!(walking_dead, 1, "{tree:#?}");

    // Alternative formats joined into one item with roles.
    for (alt, main) in COMIC_ALT_FORMATS {
        let uid = uid_of(&library, main);
        assert_eq!(uid_of(&library, alt), uid);
        let detail = library.catalog().item_get(&uid).unwrap().unwrap();
        let roles: Vec<&str> = detail.blobs.iter().map(|b| b.role.as_str()).collect();
        assert_eq!(roles, ["main", "alt-format"]);
    }

    // Titles are built from series and volume.
    let uid = uid_of(
        &library,
        "Downloads/Saga v03 (2014) (Digital) (Zone-Empire).cbz",
    );
    let s = library.catalog().suggestion_get(&uid).unwrap().unwrap();
    assert_eq!(s.fields["title"], "Saga v03");
    assert_eq!(s.fields["volume"], 3);
    assert_eq!(s.fields["year"], 2014);
}

#[test]
fn reanalysis_is_stable_and_cached() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut library) = comics_library();
    let first = analyze(&mut library);
    assert!(first.extract.content > 0);
    let before: Vec<(String, f64, String)> = all_suggestions(&library)
        .iter()
        .map(|s| (s.uid.clone(), s.confidence, path_of(s)))
        .collect();
    let tree_before = tree_paths(&library);
    let second = library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(
        second.extract.content, 0,
        "content signals are cached by hash"
    );
    assert_eq!(second.extract.paths, 0);
    assert_eq!(second.joined, 0);
    assert_eq!(second.nodes_created, 0);
    let mut after: Vec<(String, f64, String)> = all_suggestions(&library)
        .iter()
        .map(|s| (s.uid.clone(), s.confidence, path_of(s)))
        .collect();
    let mut before = before;
    before.sort_by(|a, b| a.0.cmp(&b.0));
    after.sort_by(|a, b| a.0.cmp(&b.0));
    let changed: Vec<_> = before
        .iter()
        .zip(&after)
        .filter(|(a, b)| a.2 != b.2)
        .collect();
    assert!(
        changed.is_empty(),
        "paths changed on re-analysis: {changed:#?}"
    );
    assert_eq!(tree_before, tree_paths(&library));
}

#[test]
fn moved_files_recompute_path_signals_only() {
    archivist_core::home::isolate_for_tests();
    let (dir, mut library) = comics_library();
    analyze(&mut library);
    fs::rename(
        dir.path().join("Downloads/Some Random Comic v01.cbz"),
        dir.path().join("Image/Some Random Comic v01.cbz"),
    )
    .unwrap();
    let report = analyze(&mut library);
    assert_eq!(report.extract.content, 0);
    assert_eq!(report.extract.paths, 1);
    let uid = uid_of(&library, "Image/Some Random Comic v01.cbz");
    let s = library.catalog().suggestion_get(&uid).unwrap().unwrap();
    assert_eq!(path_of(&s), "Image/Some Random Comic");
}

#[test]
fn accept_confirms_nodes_and_is_not_reanalyzed() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut library) = comics_library();
    // Every match waits for the user here.
    let mut config = library.config().clone();
    config.organize.automatic = false;
    library.save_config(config).unwrap();
    analyze(&mut library);
    let confident = library
        .catalog()
        .suggestions_list(
            &SuggestionFilter {
                min_confidence: Some(HIGH_CONFIDENCE),
                max_confidence: None,
            },
            None,
            1000,
        )
        .unwrap()
        .suggestions
        .len();
    let rev = library.catalog().ontology_rev().unwrap();
    let accepted = library.catalog_mut().accept_all(HIGH_CONFIDENCE).unwrap();
    assert_eq!(accepted, confident);
    assert!(library.catalog().ontology_rev().unwrap() > rev);

    let uid = uid_of(
        &library,
        "Downloads/Saga v03 (2014) (Digital) (Zone-Empire).cbz",
    );
    let detail = library.catalog().item_get(&uid).unwrap().unwrap();
    assert_eq!(detail.item.status, "accepted");
    assert_eq!(detail.item.title, "Saga v03");
    assert_eq!(detail.fields["volume"], 3);
    let path = &detail.item.path;
    assert!(!path.is_empty());
    assert!(path.iter().all(|n| n.status == "confirmed"));

    // Accepted items keep their place; only the rest is suggested again.
    let report = library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(report.items, COMICS.len() - accepted);
    assert!(library.catalog().suggestion_get(&uid).unwrap().is_none());
    let tree = library.catalog().ontology_tree().unwrap();
    let image = tree.iter().find(|n| n.name == "Image").unwrap();
    assert!(image.items >= 4, "{image:?}");
}

// ---------------------------------------------------------------------------------
// TTRPG
// ---------------------------------------------------------------------------------

const TTRPG: &[(&str, Expect)] = &[
    (
        "D&D 5e/Core/D&D 5E - Player's Handbook.pdf",
        Confident("D&D/5e/Core Rules"),
    ),
    (
        "D&D 5e/Core/Dungeon Master's Guide.pdf",
        Confident("D&D/5e/Core Rules"),
    ),
    (
        "D&D 5e/Adventures/Curse of Strahd/Curse of Strahd.pdf",
        Confident("D&D/5e/Adventures"),
    ),
    (
        "D&D 5e/Adventures/Tomb of Annihilation.pdf",
        Confident("D&D/5e/Adventures"),
    ),
    (
        "D&D 5e/Adventures/Lost Mine of Phandelver.pdf",
        Confident("D&D/5e/Adventures"),
    ),
    (
        "D&D 5e/Supplements/Xanathar's Guide to Everything.pdf",
        Confident("D&D/5e/Supplements"),
    ),
    (
        "D&D 5e/Supplements/Tasha's Cauldron of Everything.pdf",
        Confident("D&D/5e/Supplements"),
    ),
    (
        "D&D 5e/Settings/Eberron - Rising from the Last War.pdf",
        Confident("D&D/5e/Settings"),
    ),
    (
        "D&D 5e/Character Sheets/5E_CharacterSheet_Fillable.pdf",
        Confident("D&D/5e/Character Sheets"),
    ),
    (
        "Downloads/Dungeons & Dragons 5E - Monster Manual.pdf",
        Confident("D&D/5e/Bestiaries"),
    ),
    (
        "Downloads/DnD 5e - Mordenkainen's Tome of Foes (Supplement).pdf",
        Confident("D&D/5e/Supplements"),
    ),
    (
        "Downloads/AD&D 2nd Edition - Monstrous Manual (TSR 2140).pdf",
        Confident("D&D/AD&D 2e/Bestiaries"),
    ),
    (
        "Pathfinder 2e/PF2e Core Rulebook (Paizo).pdf",
        Confident("Pathfinder/2e/Core Rules"),
    ),
    (
        "Pathfinder 2e/Pathfinder 2e - Bestiary.pdf",
        Confident("Pathfinder/2e/Bestiaries"),
    ),
    (
        "Pathfinder 2e/Pathfinder 2e - Bestiary 2.pdf",
        Confident("Pathfinder/2e/Bestiaries"),
    ),
    (
        "Pathfinder 2e/Adventures/Abomination Vaults.pdf",
        Confident("Pathfinder/2e/Adventures"),
    ),
    (
        "Pathfinder 2e/Pathfinder 2nd Edition - Gamemastery Guide.pdf",
        Confident("Pathfinder/2e/Core Rules"),
    ),
    (
        "Downloads/PF2e - Advanced Player's Guide.pdf",
        Confident("Pathfinder/2e/Supplements"),
    ),
    (
        "Pathfinder 1e/Pathfinder RPG Core Rulebook.pdf",
        Confident("Pathfinder/1e/Core Rules"),
    ),
    (
        "Call of Cthulhu/CoC 7th Ed - Keeper Rulebook.pdf",
        Confident("Call of Cthulhu/7e/Core Rules"),
    ),
    (
        "Call of Cthulhu/CoC 7th Ed - Investigator Handbook.pdf",
        Confident("Call of Cthulhu/7e/Core Rules"),
    ),
    (
        "Call of Cthulhu/Call of Cthulhu 7e - Masks of Nyarlathotep (Campaign).pdf",
        Confident("Call of Cthulhu/7e/Adventures"),
    ),
    (
        "Blades in the Dark/Blades in the Dark - Core Rules.pdf",
        Confident("Blades in the Dark/Core Rules"),
    ),
    (
        "Blades in the Dark/Blades in the Dark - Quickstart.pdf",
        Confident("Blades in the Dark/Quickstarts"),
    ),
    (
        "Blades in the Dark/Blades in the Dark - Character Sheets.pdf",
        Confident("Blades in the Dark/Character Sheets"),
    ),
    (
        "Mothership 1e/Core/Player's Survival Guide.pdf",
        Confident("Mothership/1e/Core Rules"),
    ),
    (
        "Mothership 1e/Adventures/Dead Planet/Dead Planet.pdf",
        Confident("Mothership/1e/Adventures"),
    ),
    (
        "Shadowrun/Shadowrun Sixth World Core Rulebook.pdf",
        Confident("Shadowrun/6e/Core Rules"),
    ),
    (
        "Shadowrun/Supplements/SR5 - Run Faster.pdf",
        Confident("Shadowrun/5e/Supplements"),
    ),
    (
        "WFRP/WFRP4e - Core Rulebook.pdf",
        Confident("Warhammer Fantasy Roleplay/4e/Core Rules"),
    ),
    (
        "WFRP/Adventures/WFRP4e - Enemy in Shadows.pdf",
        Confident("Warhammer Fantasy Roleplay/4e/Adventures"),
    ),
    (
        "Cyberpunk/Cyberpunk RED Core Rulebook.pdf",
        Confident("Cyberpunk/RED/Core Rules"),
    ),
    (
        "Cyberpunk/Cyberpunk RED Jumpstart Kit.pdf",
        Confident("Cyberpunk/RED/Quickstarts"),
    ),
    (
        "Vampire/Vampire The Masquerade V5 Corebook.pdf",
        Confident("Vampire: The Masquerade/V5/Core Rules"),
    ),
    (
        "Savage Worlds/SWADE Core Rules.pdf",
        Confident("Savage Worlds/SWADE/Core Rules"),
    ),
    (
        "GURPS/GURPS 4e Basic Set Characters.pdf",
        Confident("GURPS/4e/Core Rules"),
    ),
    (
        "Old-School Essentials/OSE - Classic Fantasy Rules Tome.pdf",
        Confident("Old-School Essentials/Core Rules"),
    ),
    (
        "DCC/DCC RPG - Core Rulebook.pdf",
        Confident("Dungeon Crawl Classics/Core Rules"),
    ),
    (
        "DCC/Adventures/DCC #66.5 - Doom of the Savage Kings.pdf",
        Confident("Dungeon Crawl Classics/Adventures"),
    ),
    (
        "Downloads/Delta Green - Agent's Handbook.pdf",
        Confident("Delta Green/Core Rules"),
    ),
    (
        "Downloads/Lancer - Core Book.pdf",
        Confident("Lancer/Core Rules"),
    ),
    (
        "Downloads/Alien RPG - Core Rulebook.pdf",
        Confident("Alien RPG/Core Rules"),
    ),
    ("Downloads/scan0001.pdf", Ambiguous), // PDF info names CoC, but weakly
    ("Downloads/Random Homebrew Notes.pdf", Ambiguous),
    (
        "Downloads/Call of Cthulhu - Malleus Monstrorum.pdf",
        Ambiguous,
    ), // which edition?
    ("Starfinder/Starfinder - Alien Archive.pdf", Ambiguous), // which edition?
    (
        "Downloads/Fate Core System.pdf",
        Confident("Fate/Core Rules"),
    ),
    ("Downloads/map_dungeon.jpg", Ambiguous),
];

/// Files that must join the item of another file as extras.
const TTRPG_EXTRAS: &[(&str, &str)] = &[
    (
        "D&D 5e/Adventures/Curse of Strahd/Maps/Castle Ravenloft.jpg",
        "D&D 5e/Adventures/Curse of Strahd/Curse of Strahd.pdf",
    ),
    (
        "D&D 5e/Adventures/Curse of Strahd/Maps/Village of Barovia.jpg",
        "D&D 5e/Adventures/Curse of Strahd/Curse of Strahd.pdf",
    ),
    (
        "D&D 5e/Adventures/Curse of Strahd/Handouts/Tarokka Deck.pdf",
        "D&D 5e/Adventures/Curse of Strahd/Curse of Strahd.pdf",
    ),
    (
        "D&D 5e/Adventures/Tomb of Annihilation - Maps.zip",
        "D&D 5e/Adventures/Tomb of Annihilation.pdf",
    ),
    (
        "Mothership 1e/Adventures/Dead Planet/Handouts/handout1.png",
        "Mothership 1e/Adventures/Dead Planet/Dead Planet.pdf",
    ),
    (
        "Mothership 1e/Adventures/Dead Planet/Handouts/handout2.png",
        "Mothership 1e/Adventures/Dead Planet/Dead Planet.pdf",
    ),
];

fn ttrpg_library() -> (TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (rel, _) in TTRPG {
        let content = match *rel {
            "Downloads/scan0001.pdf" => pdf("Keeper Rulebook", "Call of Cthulhu 7th Edition"),
            "D&D 5e/Core/Dungeon Master's Guide.pdf" => pdf("Dungeon Master's Guide", "D&D"),
            _ => junk(rel),
        };
        write(root, rel, &content);
    }
    for (rel, _) in TTRPG_EXTRAS {
        write(root, rel, &junk(rel));
    }
    let library = Library::create(root, "RPGs", "ttrpg").unwrap();
    (dir, library)
}

#[test]
fn ttrpg_fixture() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut library) = ttrpg_library();
    let report = analyze(&mut library);
    // Maps and handouts are items of their own: the Curse of Strahd maps folder, its
    // Tarokka handout, the Tomb of Annihilation maps and the Dead Planet handout.
    assert_eq!(report.items, TTRPG.len() + 4);

    let (hits, total) = score(&library, TTRPG);
    assert!(
        hits * 100 >= total * 85,
        "only {hits}/{total} TTRPG items confidently correct"
    );

    let tree = tree_paths(&library);
    let systems: Vec<&str> = tree
        .iter()
        .filter(|(t, ..)| t == "system")
        .map(|(_, p, _)| p.as_str())
        .collect();
    for want in [
        "D&D",
        "Pathfinder",
        "Call of Cthulhu",
        "Blades in the Dark",
        "Cyberpunk",
    ] {
        assert_eq!(
            systems.iter().filter(|s| **s == want).count(),
            1,
            "{want} in {systems:?}"
        );
    }
    // Alias variants ("D&D 5e", "Dungeons & Dragons 5E", "DnD 5e") are one system
    // with one 5e edition.
    let fifth: Vec<_> = tree
        .iter()
        .filter(|(t, p, _)| t == "edition" && p.starts_with("D&D/") && p.ends_with("/5e"))
        .collect();
    assert_eq!(fifth.len(), 1, "{tree:#?}");
    for want in [
        "Pathfinder/2e",
        "Pathfinder/1e",
        "Call of Cthulhu/7e",
        "D&D/AD&D 2e",
    ] {
        assert!(
            tree.iter().any(|(t, p, _)| t == "edition" && p == want),
            "{want}"
        );
    }
    // Seed entries nobody uses are not in the ontology.
    assert!(!systems.contains(&"Traveller"), "{systems:?}");
    assert!(!tree.iter().any(|(_, p, _)| p == "D&D/4e"));
    // Every place analysis made is proposed until reviewed (types are tags, known).
    assert!(tree
        .iter()
        .filter(|(t, ..)| t != archivist_core::tags::TYPE)
        .all(|(_, _, status)| status == "proposed"));

    // Maps, tokens and handouts are parts of their product: items of their own, linked.
    for (part, main) in TTRPG_EXTRAS {
        let part = uid_of(&library, part);
        let main = uid_of(&library, main);
        assert_ne!(part, main);
        let detail = library.catalog().item_get(&part).unwrap().unwrap();
        assert_eq!(detail.part_of.map(|p| p.uid), Some(main), "{part}");
    }
    let uid = uid_of(
        &library,
        "D&D 5e/Adventures/Curse of Strahd/Curse of Strahd.pdf",
    );
    let detail = library.catalog().item_get(&uid).unwrap().unwrap();
    assert_eq!(detail.blobs.len(), 1);
    assert_eq!(detail.blobs[0].role, "main");
    let parts: Vec<(&str, Option<&str>)> = detail
        .parts
        .iter()
        .map(|p| (p.title.as_str(), p.item_type.as_deref()))
        .collect();
    assert_eq!(
        parts,
        [
            ("Curse of Strahd Maps", Some("Map")),
            ("Tarokka Deck", Some("Handout"))
        ]
    );
    let s = library.catalog().suggestion_get(&uid).unwrap().unwrap();
    assert_eq!(s.fields["product"], "Curse of Strahd");
    assert!(!s.reasons.is_empty());

    let uid = uid_of(&library, "D&D 5e/Core/D&D 5E - Player's Handbook.pdf");
    let s = library.catalog().suggestion_get(&uid).unwrap().unwrap();
    assert_eq!(s.fields["title"], "Player's Handbook");
}

#[test]
fn user_correction_survives_reanalysis_and_teaches_aliases() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut library) = ttrpg_library();
    analyze(&mut library);
    let uid = uid_of(&library, "Starfinder/Starfinder - Alien Archive.pdf");
    let leaf = library
        .item_assign_path(
            &uid,
            &["Starfinder", "1e", "Bestiaries", "Alien Archive"],
            Default::default(),
        )
        .unwrap();
    let path: Vec<String> = leaf
        .iter()
        .map(|id| library.catalog().node_get(*id).unwrap().unwrap())
        .map(|n| format!("{}:{}", n.name, n.status))
        .collect();
    assert_eq!(
        path,
        [
            "Starfinder:confirmed",
            "1e:confirmed",
            "Bestiaries:confirmed"
        ]
    );

    let report = library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(report.items, TTRPG.len() + 3);
    let detail = library.catalog().item_get(&uid).unwrap().unwrap();
    assert_eq!(detail.item.status, "accepted");
    assert_eq!(
        detail.item.path.iter().map(|n| n.id).collect::<Vec<_>>(),
        leaf
    );
    assert_eq!(detail.item.title, "Alien Archive");
    assert_eq!(detail.fields["product"], "Alien Archive");

    // Optional levels can be skipped by giving fewer names.
    let uid = uid_of(&library, "Downloads/Fate Core System.pdf");
    let leaf = library
        .item_assign_path(
            &uid,
            &["Fate", "Core Rules", "Fate Core System"],
            Default::default(),
        )
        .unwrap();
    let names: Vec<String> = leaf
        .iter()
        .map(|id| library.catalog().node_get(*id).unwrap().unwrap())
        .map(|n| n.name)
        .collect();
    assert_eq!(names, ["Fate", "Core Rules"]);
}

#[test]
fn correction_alias_converges_similar_items() {
    archivist_core::home::isolate_for_tests();
    // Review C6: a correction applies to its item only; teaching the extracted value
    // as an alias is an explicit opt-in.
    for teach in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        for rel in [
            "Homebrew/Kingdoms of Ash - Core Rulebook.pdf",
            "Homebrew/Kingdoms of Ash - Bestiary.pdf",
        ] {
            write(dir.path(), rel, &junk(rel));
        }
        let mut library = Library::create(dir.path(), "RPGs", "ttrpg").unwrap();
        analyze(&mut library);
        let uid = uid_of(&library, "Homebrew/Kingdoms of Ash - Core Rulebook.pdf");
        let suggestion = library.catalog().suggestion_get(&uid).unwrap().unwrap();
        let candidates = archivist_core::teach_candidates(&suggestion);
        assert!(
            candidates
                .iter()
                .any(|c| c.level == "system" && c.value == "Kingdoms of Ash"),
            "{candidates:?}"
        );
        // The user files the first one under a system with a different name.
        let options = archivist_core::AssignOptions {
            teach: if teach {
                vec!["Kingdoms of Ash".into()]
            } else {
                Vec::new()
            },
        };
        library
            .item_assign_path_with(
                &uid,
                &["Ashen Realms", "Core Rules", "Core Rulebook"],
                Default::default(),
                &options,
            )
            .unwrap();
        let ashen = library
            .catalog()
            .node_find("system", "Ashen Realms")
            .unwrap()
            .unwrap();
        let aliases = library.catalog().node_get(ashen).unwrap().unwrap().aliases;
        assert_eq!(
            aliases.contains(&"kingdoms of ash".to_owned()),
            teach,
            "{aliases:?}"
        );
        library
            .analyze(&NoProgress, &AtomicBool::new(false))
            .unwrap();
        let other = uid_of(&library, "Homebrew/Kingdoms of Ash - Bestiary.pdf");
        let s = library.catalog().suggestion_get(&other).unwrap().unwrap();
        // Places only, not the type tag "Core rules" the file names give.
        let systems: Vec<_> = library
            .catalog()
            .ontology_tree()
            .unwrap()
            .into_iter()
            .filter(|n| n.type_id == "system")
            .collect();
        if teach {
            assert_eq!(path_of(&s), "Ashen Realms/Bestiaries");
            // The old proposed system was pruned: nothing uses it any more.
            assert_eq!(
                library
                    .catalog()
                    .node_find("system", "Kingdoms of Ash")
                    .unwrap(),
                Some(ashen)
            );
            assert_eq!(systems.len(), 1, "{systems:#?}");
        } else {
            assert_eq!(path_of(&s), "Kingdoms of Ash/Bestiaries");
            assert_eq!(systems.len(), 2, "{systems:#?}");
        }
    }
    // A value that is not one of the item's extracted values is refused.
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "x/Foo - Core.pdf", &junk("x"));
    let mut library = Library::create(dir.path(), "RPGs", "ttrpg").unwrap();
    analyze(&mut library);
    let uid = uid_of(&library, "x/Foo - Core.pdf");
    let options = archivist_core::AssignOptions {
        teach: vec!["Never Seen".into()],
    };
    assert!(library
        .item_assign_path_with(&uid, &["Bar", "Core Rules"], Default::default(), &options)
        .is_err());
}

#[test]
fn rename_merge_reject() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut library) = ttrpg_library();
    analyze(&mut library);
    let catalog = library.catalog_mut();
    let dnd = catalog.node_find("system", "D&D").unwrap().unwrap();

    // Rename keeps the old name as an alias; re-analysis still matches.
    catalog.node_rename(dnd, "Dungeons & Dragons").unwrap();
    library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    let uid = uid_of(
        &library,
        "Downloads/Dungeons & Dragons 5E - Monster Manual.pdf",
    );
    let s = library.catalog().suggestion_get(&uid).unwrap().unwrap();
    assert_eq!(path_of(&s), "Dungeons & Dragons/5e/Bestiaries");

    // Merge AD&D 2e into 5e (contrived): items follow, names become aliases.
    let catalog = library.catalog_mut();
    let e5 = catalog.node_find("edition", "5e").unwrap().unwrap();
    let e2 = catalog.node_find("edition", "AD&D 2e").unwrap().unwrap();
    catalog.node_merge(&[e2], e5).unwrap();
    assert!(catalog.node_get(e2).unwrap().is_none());
    let aliases = catalog.node_get(e5).unwrap().unwrap().aliases;
    assert!(aliases.contains(&"ad and d 2e".to_owned()), "{aliases:?}");
    let uid = uid_of(
        &library,
        "Downloads/AD&D 2nd Edition - Monstrous Manual (TSR 2140).pdf",
    );
    let s = library.catalog().suggestion_get(&uid).unwrap().unwrap();
    assert_eq!(path_of(&s), "Dungeons & Dragons/5e/Bestiaries");

    // Reject a proposed system: its items fall back to the inbox and re-analysis
    // does not propose it again.
    let catalog = library.catalog_mut();
    let lancer = catalog.node_find("system", "Lancer").unwrap().unwrap();
    let affected = catalog.node_reject(lancer).unwrap();
    assert_eq!(affected, 1);
    let uid = uid_of(&library, "Downloads/Lancer - Core Book.pdf");
    assert_eq!(
        library
            .catalog()
            .item_get(&uid)
            .unwrap()
            .unwrap()
            .item
            .status,
        "inbox"
    );
    library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert!(library
        .catalog()
        .node_find("system", "Lancer")
        .unwrap()
        .is_none());
    let s = library.catalog().suggestion_get(&uid).unwrap().unwrap();
    assert!(!path_of(&s).starts_with("Lancer"), "{}", path_of(&s));
    assert!(s.confidence < HIGH_CONFIDENCE);
}

#[test]
fn rejected_suggestion_is_not_proposed_again() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut library) = ttrpg_library();
    analyze(&mut library);
    let uid = uid_of(&library, "Downloads/Lancer - Core Book.pdf");
    let before = library.catalog().suggestion_get(&uid).unwrap().unwrap();
    library.catalog_mut().suggestion_reject(&uid).unwrap();
    assert!(library.catalog().suggestion_get(&uid).unwrap().is_none());
    assert_eq!(
        library
            .catalog()
            .item_get(&uid)
            .unwrap()
            .unwrap()
            .item
            .status,
        "inbox"
    );
    library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    // The same evidence leads to the same path: no suggestion, still in the inbox.
    assert!(!path_of(&before).is_empty());
    assert!(library.catalog().suggestion_get(&uid).unwrap().is_none());
    assert_eq!(
        library
            .catalog()
            .item_get(&uid)
            .unwrap()
            .unwrap()
            .item
            .status,
        "inbox"
    );
}

#[test]
fn join_and_split_items() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut library) = ttrpg_library();
    analyze(&mut library);
    let a = uid_of(
        &library,
        "Blades in the Dark/Blades in the Dark - Core Rules.pdf",
    );
    let b = uid_of(
        &library,
        "Blades in the Dark/Blades in the Dark - Character Sheets.pdf",
    );
    library.catalog_mut().item_join(&a, &[&b]).unwrap();
    assert_eq!(
        uid_of(
            &library,
            "Blades in the Dark/Blades in the Dark - Character Sheets.pdf"
        ),
        a
    );
    let detail = library.catalog().item_get(&a).unwrap().unwrap();
    let extra = detail
        .blobs
        .iter()
        .find(|b| b.role == "extra")
        .unwrap()
        .hash;

    let new = library.catalog_mut().item_split(&a, &[extra]).unwrap();
    assert_eq!(new.len(), 1);
    assert_eq!(
        uid_of(
            &library,
            "Blades in the Dark/Blades in the Dark - Character Sheets.pdf"
        ),
        new[0]
    );
    assert!(library
        .catalog_mut()
        .item_split(&a, &[detail.blobs[0].hash])
        .is_err());

    // Analysis does not regroup items the user grouped by hand.
    library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_ne!(
        uid_of(
            &library,
            "Blades in the Dark/Blades in the Dark - Character Sheets.pdf"
        ),
        a
    );
}

#[test]
fn cancelled_analysis_writes_nothing() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut library) = comics_library();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let report = library
        .analyze(&NoProgress, &AtomicBool::new(true))
        .unwrap();
    assert!(report.cancelled);
    assert!(all_suggestions(&library).is_empty());
    assert!(library.catalog().ontology_tree().unwrap().is_empty());
}

#[test]
fn progress_reports_phases() {
    archivist_core::home::isolate_for_tests();
    let (_dir, mut library) = comics_library();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let phases = std::sync::Mutex::new(BTreeMap::new());
    let sink = |p: archivist_core::AnalysisProgress| {
        *phases
            .lock()
            .unwrap()
            .entry(format!("{:?}", p.phase))
            .or_insert(0) += 1;
    };
    library.analyze(&sink, &AtomicBool::new(false)).unwrap();
    let phases = phases.into_inner().unwrap();
    for phase in ["Extracting", "Grouping", "Resolving", "Writing"] {
        assert!(phases.contains_key(phase), "{phase} in {phases:?}");
    }
}

/// 20k items, mixed layout: analysis must stay well under a minute (release build).
#[test]
#[ignore = "performance; run with --ignored --release"]
fn perf_20k_items() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let publishers = ["Marvel", "DC", "Image", "Dark Horse", "IDW"];
    for i in 0..20_000 {
        let series = format!("Series {}", i / 20);
        let rel = if i % 3 == 0 {
            format!("Downloads/{series} v{:02} (2019) (Digital).cbz", i % 20 + 1)
        } else {
            format!(
                "{}/{series}/{series} v{:02}.cbz",
                publishers[i % 5],
                i % 20 + 1
            )
        };
        write(dir.path(), &rel, rel.as_bytes());
    }
    let mut library = Library::create(dir.path(), "Big", "comics").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let started = std::time::Instant::now();
    let report = library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    let elapsed = started.elapsed();
    eprintln!(
        "analyzed {} items in {elapsed:.2?}: {report:?}",
        report.items
    );
    assert_eq!(report.items, 20_000);
    assert!(elapsed.as_secs() < 60, "took {elapsed:?}");
    let started = std::time::Instant::now();
    library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    eprintln!("re-analysis in {:.2?}", started.elapsed());
    // Tags (design §4.2): applying all of them again, and a pass that changes nothing.
    let catalog = dir.path().join(".archivist").join("catalog.sqlite3");
    rusqlite::Connection::open(catalog)
        .unwrap()
        .execute("DELETE FROM item_tags", [])
        .unwrap();
    let started = std::time::Instant::now();
    let report = library.tags_refresh().unwrap();
    eprintln!("tags applied in {:.2?}: {report:?}", started.elapsed());
    let started = std::time::Instant::now();
    library.tags_refresh().unwrap();
    eprintln!("tags checked in {:.2?}", started.elapsed());
}

fn epub(title: &str, author: &str, series: Option<&str>) -> Vec<u8> {
    let series = series
        .map(|s| format!(r#"<meta name="calibre:series" content="{s}"/>"#))
        .unwrap_or_default();
    let opf = format!(
        r#"<package><metadata><dc:title>{title}</dc:title><dc:creator>{author}</dc:creator>{series}</metadata></package>"#
    );
    let container =
        r#"<container><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>"#;
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut out);
        let options = zip::write::SimpleFileOptions::default();
        for (name, content) in [
            ("mimetype", "application/epub+zip"),
            ("META-INF/container.xml", container),
            ("content.opf", opf.as_str()),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    out.into_inner()
}

#[test]
fn books_use_embedded_metadata() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "Downloads/guards.epub",
        &epub("Guards! Guards!", "Terry Pratchett", Some("Discworld")),
    );
    write(
        dir.path(),
        "Downloads/mort.epub",
        &epub("Mort", "Terry Pratchett", Some("Discworld")),
    );
    write(
        dir.path(),
        "Downloads/Ursula K. Le Guin - A Wizard of Earthsea.epub",
        b"not a zip",
    );
    let mut library = Library::create(dir.path(), "Books", "books").unwrap();
    // Every match waits for the user here.
    let mut config = library.config().clone();
    config.organize.automatic = false;
    library.save_config(config).unwrap();
    analyze(&mut library);
    let uid = uid_of(&library, "Downloads/guards.epub");
    let s = library.catalog().suggestion_get(&uid).unwrap().unwrap();
    assert_eq!(path_of(&s), "Terry Pratchett/Discworld");
    assert_eq!(s.fields["title"], "Guards! Guards!");
    assert!(s.confidence >= HIGH_CONFIDENCE, "{s:?}");
    let uid = uid_of(
        &library,
        "Downloads/Ursula K. Le Guin - A Wizard of Earthsea.epub",
    );
    let s = library.catalog().suggestion_get(&uid).unwrap().unwrap();
    assert_eq!(path_of(&s), "Ursula K. Le Guin");
    assert_eq!(s.fields["title"], "A Wizard of Earthsea");
}

#[test]
fn fuzzy_matches_are_never_bulk_accepted() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "Marvel/Daredevil/Daredevil v01.cbz",
        &cbz(None, "dd1"),
    );
    write(
        dir.path(),
        "Image/Black Hunter 939/Black Hunter 939 v01.cbz",
        &cbz(None, "bh"),
    );
    let mut library = Library::create(dir.path(), "Test", "comics").unwrap();
    analyze(&mut library);
    library.catalog_mut().accept_all(0.0).unwrap();

    write(dir.path(), "Marvel/Daredevl v02.cbz", &cbz(None, "dd2"));
    write(
        dir.path(),
        "Inbox/Black Hunter 439 v01.cbz",
        &cbz(None, "bh2"),
    );
    analyze(&mut library);
    let typo = library
        .catalog()
        .suggestion_get(&uid_of(&library, "Marvel/Daredevl v02.cbz"))
        .unwrap()
        .unwrap();
    assert_eq!(path_of(&typo), "Marvel/Daredevil");
    assert!(typo.confidence < HIGH_CONFIDENCE, "{}", typo.confidence);
    // A different number is a different series, not a typo.
    let other = library
        .catalog()
        .suggestion_get(&uid_of(&library, "Inbox/Black Hunter 439 v01.cbz"))
        .unwrap();
    assert!(
        other
            .as_ref()
            .is_none_or(|s| !path_of(s).ends_with("Black Hunter 939")),
        "{other:?}"
    );
}

#[test]
fn unreadable_files_are_extracted_again_later() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let bytes = cbz(Some(&comicinfo("Saga", "Image", "1")), "saga");
    write(dir.path(), "In/saga.cbz", &bytes);
    let mut library = Library::create(dir.path(), "Test", "comics").unwrap();
    let cancel = AtomicBool::new(false);
    library.scan(&NoProgress, &cancel).unwrap();
    // Gone (unplugged, locked) between scan and analysis: not cached as "no metadata".
    fs::remove_file(dir.path().join("In/saga.cbz")).unwrap();
    let report = library.analyze(&NoProgress, &cancel).unwrap();
    assert!(!report.extract.errors.is_empty());
    write(dir.path(), "In/saga.cbz", &bytes);
    // Written again it has a new time: only content a scan has seen is read (C21).
    library.scan(&NoProgress, &cancel).unwrap();
    library.analyze(&NoProgress, &cancel).unwrap();
    let uid = uid_of(&library, "In/saga.cbz");
    let detail = library.catalog().item_get(&uid).unwrap().unwrap();
    assert!(
        detail.signals.iter().any(|s| s.source == "comicinfo"),
        "{:?}",
        detail.signals
    );
}

/// The fake PDF helper (`tests/support/fake_render.rs`) as the library's renderer.
fn fake_renderer() -> archivist_core::RenderConfig {
    archivist_core::RenderConfig::new(env!("CARGO_BIN_EXE_archivist-fake-render"), "pdfium")
}

/// Review X2, X3: PDF details are read by the PDF helper process, so a PDF that kills
/// its reader costs that PDF its details, never the analysis (or the app).
#[test]
fn pdf_details_come_from_the_helper_and_its_crashes_stay_there() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "crash.pdf", &pdf("Evil", "x"));
    write(dir.path(), "good.pdf", &pdf("Fine Book", "x"));
    let mut library = Library::create(dir.path(), "T", "ttrpg").unwrap();

    // Without the helper: no PDF is read, nothing is recorded, nothing fails.
    let report = analyze(&mut library);
    assert!(
        report.extract.errors.is_empty(),
        "{:?}",
        report.extract.errors
    );
    let good = uid_of(&library, "good.pdf");
    let detail = library.catalog().item_get(&good).unwrap().unwrap();
    assert!(!detail.signals.iter().any(|s| s.source == "pdfinfo"));

    // With it: details for the good one, the crash is that file's error.
    library.set_renderer(Some(fake_renderer()));
    let report = analyze(&mut library);
    assert!(
        report
            .extract
            .errors
            .iter()
            .any(|(p, m)| p == "crash.pdf" && m.contains("helper")),
        "{:?}",
        report.extract.errors
    );
    let detail = library.catalog().item_get(&good).unwrap().unwrap();
    let title = detail
        .signals
        .iter()
        .find(|s| s.source == "pdfinfo" && s.key == "title")
        .map(|s| s.value.clone());
    assert_eq!(title.as_deref(), Some("Fine Book"));
    assert!(detail
        .signals
        .iter()
        .any(|s| s.source == "pdfinfo" && s.key == "page_count" && s.value == "1"));
    // Both are recorded: the crash is not retried until CONTENT_VERSION changes.
    let again = analyze(&mut library);
    assert_eq!(again.extract.content, 0);
}

#[test]
fn a_file_that_crashed_extraction_is_skipped_next_time() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    // CBZ, not PDF: PDFs are read by the helper process and need no marker here.
    let xml = "<ComicInfo><Series>Crashy</Series></ComicInfo>";
    let bytes = cbz(Some(xml), "a");
    write(dir.path(), "a.cbz", &bytes);
    let innocent = cbz(
        Some("<ComicInfo><Series>Innocent</Series></ComicInfo>"),
        "c",
    );
    write(dir.path(), "c.cbz", &innocent);
    let mut library = Library::create(dir.path(), "T", "comics").unwrap();
    let marker_of = |bytes: &[u8]| {
        let hash = archivist_core::ContentHash::from(blake3::hash(bytes));
        dir.path()
            .join(archivist_core::META_DIR)
            .join(archivist_core::extract::ATTEMPTS_DIR)
            .join(format!("{}.extract", hash.to_hex()))
    };
    let leave = |marker: &std::path::Path, text: String| {
        write(
            dir.path(),
            marker.strip_prefix(dir.path()).unwrap().to_str().unwrap(),
            text.as_bytes(),
        )
    };
    let version = archivist_core::extract::CONTENT_VERSION;
    // What a process that died while parsing this file alone leaves behind.
    let marker = marker_of(&bytes);
    leave(&marker, format!("{version} solo"));
    // What a process that died while parsing this file among others leaves behind:
    // only a suspect (C28), tried again alone.
    let suspect = marker_of(&innocent);
    leave(&suspect, version.to_string());
    let report = analyze(&mut library);
    assert!(!suspect.exists());
    assert!(
        !report.extract.errors.iter().any(|(p, _)| p == "c.cbz"),
        "{:?}",
        report.extract.errors
    );
    let detail = library
        .catalog()
        .item_get(&uid_of(&library, "c.cbz"))
        .unwrap()
        .unwrap();
    assert!(detail.signals.iter().any(|s| s.source == "comicinfo"));
    assert!(
        report
            .extract
            .errors
            .iter()
            .any(|(p, m)| p == "a.cbz" && m.contains("last time")),
        "{:?}",
        report.extract.errors
    );
    assert!(!marker.exists(), "the skip is recorded, the marker removed");
    let uid = uid_of(&library, "a.cbz");
    let detail = library.catalog().item_get(&uid).unwrap().unwrap();
    assert!(!detail.signals.iter().any(|s| s.source == "comicinfo"));
    // Not retried on the next analysis (only a new CONTENT_VERSION retries).
    let again = library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(again.extract.content, 0);
    // A normal extraction leaves no marker behind.
    write(dir.path(), "b.cbz", &cbz(Some(xml), "b"));
    analyze(&mut library);
    let attempts = dir.path().join(".archivist").join("attempts");
    assert_eq!(fs::read_dir(&attempts).map(|d| d.count()).unwrap_or(0), 0);
}

/// A cancel stops the analysis within moments even while the PDF helper is stuck on
/// files (and more wait for a helper slot): the helpers are stopped, nothing is
/// recorded for those files and no suggestion is written.
#[test]
fn cancel_mid_extraction_stops_stuck_pdf_helpers() {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    // The fake helper sleeps a minute on these (its timeout here is 15 s).
    for i in 0..8 {
        write(
            dir.path(),
            &format!("hang {i}.pdf"),
            &pdf(&format!("Stuck {i}"), "x"),
        );
    }
    let mut library = Library::create(dir.path(), "T", "ttrpg").unwrap();
    library.set_renderer(Some(fake_renderer()));
    let cancel = AtomicBool::new(false);
    library.scan(&NoProgress, &cancel).unwrap();

    let started = Instant::now();
    let report = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            cancel.store(true, Ordering::Relaxed);
        });
        library.analyze(&NoProgress, &cancel).unwrap()
    });
    let took = started.elapsed();
    assert!(report.cancelled);
    assert!(took < Duration::from_secs(3), "{took:?}");
    // Not an error, nothing cached: the next analysis reads them again.
    assert!(
        report.extract.errors.is_empty(),
        "{:?}",
        report.extract.errors
    );
    assert_eq!(report.extract.content, 0);
    assert!(all_suggestions(&library).is_empty());
    let uid = uid_of(&library, "hang 0.pdf");
    let detail = library.catalog().item_get(&uid).unwrap().unwrap();
    assert!(!detail.signals.iter().any(|s| s.source == "pdfinfo"));
}

/// A library whose organizing was turned off by an older version (`[organize] enabled =
/// false`): its files stay where they are, but its items are identified like any other's.
#[test]
fn a_library_with_organizing_off_keeps_its_files_in_place() {
    archivist_core::home::isolate_for_tests();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(root, "Downloads/Saga v01.cbz", &cbz(Some(SAGA_INFO), "one"));
    drop(Library::create(root, "Comics", "comics").unwrap());
    let path = root.join(".archivist/library.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let old = text.replace("automatic = true", "enabled = false");
    assert_ne!(text, old);
    std::fs::write(&path, old).unwrap();

    let mut library = Library::open(root).unwrap();
    assert_eq!(library.config().filing.mode, FilingMode::CatalogOnly);
    analyze(&mut library);
    assert_eq!(items(&library)[0].status, "accepted");
    assert!(root.join("Downloads/Saga v01.cbz").is_file());

    // Moving files can be chosen later: the old switch is gone from the file then.
    let mut config = library.config().clone();
    config.filing.mode = FilingMode::Move;
    library.save_config(config).unwrap();
    drop(library);
    assert!(!std::fs::read_to_string(&path)
        .unwrap()
        .contains("enabled = false"));
    let library = Library::open(root).unwrap();
    assert_eq!(library.config().filing.mode, FilingMode::Move);
}

const SAGA_INFO: &str = "<?xml version=\"1.0\"?><ComicInfo><Series>Saga</Series><Number>1</Number>\
     <Publisher>Image</Publisher><Year>2012</Year></ComicInfo>";

/// What the file itself says is accepted without asking; the same place read from folders
/// and names waits for the user. A match that was wrong is not made again.
#[test]
fn only_matches_a_source_knows_are_made_by_themselves() {
    archivist_core::home::isolate_for_tests();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(
        root,
        "Image/Saga/Saga v01.cbz",
        &cbz(Some(SAGA_INFO), "one"),
    );
    write(root, "Image/Saga/Saga v02.cbz", &cbz(None, "two"));
    let mut library = Library::create(root, "Comics", "comics").unwrap();
    let report = analyze(&mut library);
    assert_eq!((report.matched, report.suggestions), (1, 1), "{report:?}");
    let matched = |library: &Library| {
        let filter = ItemFilter {
            list: ItemList::Matched,
            ..ItemFilter::default()
        };
        library
            .catalog()
            .items_query(&filter, None, 10)
            .unwrap()
            .items
    };
    let one = matched(&library);
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].status, "accepted");

    // A pass that is stopped changes nothing.
    let before = library.catalog().stats().unwrap();
    let stopped = library
        .refresh_suggestions_until(&std::sync::atomic::AtomicBool::new(true))
        .unwrap();
    assert!(stopped.cancelled);
    assert_eq!(library.catalog().stats().unwrap(), before);

    library.item_unplace(&one[0].uid).unwrap();
    analyze(&mut library);
    assert!(matched(&library).is_empty());
    let item = items(&library).into_iter().find(|i| i.uid == one[0].uid);
    assert_eq!(item.unwrap().status, "inbox");

    // Off, everything waits for the user.
    let dir = TempDir::new().unwrap();
    write(dir.path(), "Saga v01.cbz", &cbz(Some(SAGA_INFO), "one"));
    let mut library = Library::create(dir.path(), "Comics", "comics").unwrap();
    let mut config = library.config().clone();
    config.organize.automatic = false;
    library.save_config(config).unwrap();
    let report = analyze(&mut library);
    assert_eq!((report.matched, report.confident), (0, 1));
}

/// A folder left as it is (`[[organize.folder]]`, `scheme = "keep"`): its items are
/// catalogued but get no place, wait neither in review nor in the inbox, and come back
/// when the folder is organized again.
#[test]
fn a_folder_left_as_it_is_gets_no_places() {
    archivist_core::home::isolate_for_tests();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(
        root,
        "D&D/5e/Adventures/Curse of Strahd/Curse of Strahd.pdf",
        &pdf("Curse of Strahd", "Adventure"),
    );
    write(root, "Maps/Forest/Forest Clearing.zip", &junk("forest"));
    write(root, "Maps/Harbor.pdf", &junk("harbor"));
    write(root, "Tokens/Goblin.zip", &junk("goblin"));
    let mut library = Library::create(root, "RPGs", "ttrpg").unwrap();
    let mut config = library.config().clone();
    config.organize.folders.push(archivist_core::FolderScheme {
        path: "/maps/".into(),
        scheme: archivist_core::FolderSchemeKind::Keep,
    });
    library.save_config(config).unwrap();
    assert_eq!(
        library.config().organize.folders[0].path,
        "maps",
        "written cleanly"
    );
    analyze(&mut library);

    let status = |library: &Library, rel: &str| {
        let item = library
            .catalog()
            .item_get(&uid_of(library, rel))
            .unwrap()
            .unwrap();
        (item.item.status, item.suggestion.is_some())
    };
    for rel in ["Maps/Forest/Forest Clearing.zip", "Maps/Harbor.pdf"] {
        assert_eq!(status(&library, rel), ("kept".into(), false), "{rel}");
    }
    assert_ne!(status(&library, "Tokens/Goblin.zip").0, "kept");
    assert_eq!(
        status(
            &library,
            "D&D/5e/Adventures/Curse of Strahd/Curse of Strahd.pdf"
        )
        .0,
        "proposed"
    );
    let stats = library.catalog().stats().unwrap();
    assert_eq!(stats.items, 4);
    assert_eq!(
        stats.items_inbox, 1,
        "only the token is unsorted: {stats:?}"
    );

    // Organized again: the maps wait for a place like everything else.
    let mut config = library.config().clone();
    config.organize.folders.clear();
    library.save_config(config).unwrap();
    library.refresh_suggestions().unwrap();
    assert_ne!(status(&library, "Maps/Harbor.pdf").0, "kept");

    // Two schemes for one folder are refused.
    let mut config = library.config().clone();
    for path in ["Maps", "maps/"] {
        config.organize.folders.push(archivist_core::FolderScheme {
            path: path.into(),
            scheme: archivist_core::FolderSchemeKind::Keep,
        });
    }
    assert!(library.save_config(config).is_err());
}
