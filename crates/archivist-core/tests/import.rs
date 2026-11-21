//! Import of Library Desk (prototype) libraries (design §11).

use archivist_core::{
    import::{self, ImportProgress},
    Error, Library, NoProgress, META_DIR,
};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

const LEGACY_SCHEMA: &str = include_str!("../../../legacy/library_desk/schema.sql");

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// `(title, volume, reading, tags as (tag id, position), files as (path, preferred))`.
type LegacyEdition<'a> = (
    &'a str,
    &'a str,
    &'a str,
    &'a [(&'a str, i64)],
    &'a [(&'a str, bool)],
);

/// A prototype catalog in `root`: `kind`, hierarchy `(type, required)`, tag types
/// `(id, label)`, tags `(id, type, name)`, editions `(title, volume, reading, tags as
/// (tag id, position), files as (path, preferred))`.
struct Legacy<'a> {
    kind: &'a str,
    hierarchy: &'a [(&'a str, bool)],
    types: &'a [(&'a str, &'a str)],
    tags: &'a [(&'a str, &'a str, &'a str)],
    editions: &'a [LegacyEdition<'a>],
}

fn legacy_db(root: &Path, legacy: &Legacy) {
    let db = Connection::open(root.join(import::LEGACY_DB)).unwrap();
    db.execute_batch(LEGACY_SCHEMA).unwrap();
    let hierarchy: Vec<Value> = legacy
        .hierarchy
        .iter()
        .map(|(t, required)| json!({ "type": t, "required": required }))
        .collect();
    let settings = json!({ "hierarchy": hierarchy, "filename": "{title}", "inbox": "Inbox" });
    db.execute(
        "INSERT INTO library VALUES ('legacy-1', 'Old Desk', ?1, ?2)",
        params![legacy.kind, settings.to_string()],
    )
    .unwrap();
    for (id, label) in legacy.types {
        db.execute("INSERT INTO tag_types VALUES (?1, ?2)", params![id, label])
            .unwrap();
    }
    for (id, ty, name) in legacy.tags {
        db.execute(
            "INSERT INTO tags VALUES (?1, ?2, ?3)",
            params![id, ty, name],
        )
        .unwrap();
    }
    for (title, volume, reading, tags, files) in legacy.editions {
        db.execute(
            "INSERT INTO editions(title, volume, reading) VALUES (?1, ?2, ?3)",
            params![title, volume, reading],
        )
        .unwrap();
        let edition = db.last_insert_rowid();
        for (tag, position) in *tags {
            db.execute(
                "INSERT INTO edition_tags VALUES (?1, ?2, ?3)",
                params![edition, tag, position],
            )
            .unwrap();
        }
        for (path, preferred) in *files {
            db.execute(
                "INSERT INTO files(edition_id, path, size, mtime, device, inode, preferred)
                 VALUES (?1, ?2, 1, 1, '1', '1', ?3)",
                params![edition, path, preferred],
            )
            .unwrap();
        }
    }
}

/// Rows of the imported catalog, by title: (status, reading, fields, leaf path).
fn items(root: &Path) -> Vec<(String, String, String, Value, String)> {
    let db = Connection::open(root.join(META_DIR).join("catalog.sqlite3")).unwrap();
    let mut stmt = db
        .prepare(
            "SELECT i.title, i.status, i.reading, i.fields,
                    COALESCE((WITH RECURSIVE up(id, name, parent, depth) AS (
                        SELECT n.id, n.name, n.parent_id, 0 FROM nodes n WHERE n.id = i.leaf_node
                        UNION ALL
                        SELECT n.id, n.name, n.parent_id, up.depth + 1 FROM nodes n
                        JOIN up ON n.id = up.parent)
                      SELECT group_concat(name, '/') FROM (SELECT name FROM up ORDER BY depth DESC)), '')
             FROM items i ORDER BY i.title COLLATE NOCASE",
        )
        .unwrap();
    stmt.query_map([], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            serde_json::from_str(&r.get::<_, String>(3)?).unwrap(),
            r.get(4)?,
        ))
    })
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

fn query_one<T: rusqlite::types::FromSql>(root: &Path, sql: &str) -> T {
    let db = Connection::open(root.join(META_DIR).join("catalog.sqlite3")).unwrap();
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn comics_library_imports_editions_tags_and_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "Marvel/Daredevil/Daredevil - Vol 01.cbz",
        b"daredevil one cbz",
    );
    write(
        root,
        "Marvel/Daredevil/Daredevil - Vol 01.pdf",
        b"daredevil one pdf",
    );
    write(root, "Downloads/saga3.cbz", b"saga three");
    write(root, "loose.cbz", b"loose");
    write(root, "Inbox/new.cbz", b"not yet filed in the prototype");
    write(root, "Read/old.mobi", b"a mobi the prototype filed");
    legacy_db(
        root,
        &Legacy {
            kind: "Comics",
            hierarchy: &[("publisher", true), ("series", false)],
            types: &[("publisher", "Publisher"), ("series", "Series")],
            tags: &[
                ("t1", "publisher", "Marvel"),
                ("t2", "series", "Daredevil"),
                ("t3", "publisher", "Image"),
                ("t4", "series", "Saga"),
                ("t5", "publisher", "Unused Press"),
                ("t6", "series", "Orphan Series"),
                ("t7", "publisher", "Second Publisher"),
            ],
            editions: &[
                (
                    "Daredevil",
                    "1",
                    "Read",
                    &[("t1", 0), ("t2", 0)],
                    &[
                        ("Marvel/Daredevil/Daredevil - Vol 01.pdf", false),
                        ("Marvel/Daredevil/Daredevil - Vol 01.cbz", true),
                    ],
                ),
                (
                    "Saga",
                    "3",
                    "Reading",
                    &[("t3", 0), ("t7", 1), ("t4", 0)],
                    &[("Downloads/saga3.cbz", true)],
                ),
                (
                    "Ghost",
                    "",
                    "Unread",
                    &[("t1", 0)],
                    &[("Marvel/ghost.cbz", true)],
                ),
                ("Loose", "x", "Unmarked", &[], &[("loose.cbz", true)]),
                (
                    "Old",
                    "",
                    "Unmarked",
                    &[("t3", 0)],
                    &[("Read/old.mobi", true)],
                ),
            ],
        },
    );
    let before = fs::read(root.join(import::LEGACY_DB)).unwrap();

    let info = import::detect(root).expect("a prototype library");
    assert_eq!(
        (info.preset.as_str(), info.editions, info.files),
        ("comics", 5, 6)
    );
    assert_eq!(info.name, "Old Desk");

    let updates = AtomicU64::new(0);
    let sink = |_: ImportProgress| {
        updates.fetch_add(1, Ordering::Relaxed);
    };
    let report = import::run(root, &sink, &AtomicBool::new(false)).unwrap();
    assert!(updates.load(Ordering::Relaxed) > 0);
    assert!(!report.cancelled);
    assert_eq!(report.items, 4, "{report:#?}");
    assert_eq!(report.editions_without_files, 1);
    assert_eq!(report.files_missing, ["Marvel/ghost.cbz"]);
    assert_eq!(report.files_attached, 5);
    assert_eq!((report.filed, report.accepted, report.unplaced), (1, 2, 1));
    // "Second Publisher" is a second publisher of Saga; "Orphan Series" has no parent.
    assert_eq!(report.tags_dropped, 2, "{report:#?}");
    assert!(report.free_types.is_empty());

    // The prototype catalog is untouched, and the folder is a library now.
    assert_eq!(fs::read(root.join(import::LEGACY_DB)).unwrap(), before);
    assert!(import::detect(root).is_none());
    assert!(matches!(
        import::run(root, &NoProgress, &AtomicBool::new(false)),
        Err(Error::AlreadyLibrary(_))
    ));

    let library = Library::open(root).unwrap();
    let config = library.config();
    assert_eq!(config.kind, "comics");
    assert_eq!(config.filing.inbox, "Inbox");
    assert!(config.scan.extensions.contains(&"mobi".to_owned()));
    drop(library);

    let rows = items(root);
    let titles: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(titles, ["Daredevil", "Loose", "new", "Old", "Saga"]);
    let get = |title: &str| rows.iter().find(|r| r.0 == title).unwrap();
    let daredevil = get("Daredevil");
    assert_eq!(daredevil.1, "filed");
    assert_eq!(daredevil.2, "read");
    assert_eq!(daredevil.3["volume"], json!(1));
    assert_eq!(daredevil.4, "Marvel/Daredevil");
    let saga = get("Saga");
    assert_eq!((saga.1.as_str(), saga.2.as_str()), ("accepted", "reading"));
    assert_eq!(saga.4, "Image/Saga");
    assert_eq!(get("Old").1, "accepted");
    assert_eq!(get("Old").4, "Image");
    let loose = get("Loose");
    assert_eq!((loose.1.as_str(), loose.4.as_str()), ("inbox", ""));
    assert_eq!(loose.3["volume"], json!("x"));
    // Files the prototype never catalogued stay inbox items of their own.
    assert_eq!(get("new").1, "inbox");

    // The preferred file is the main one; the same name in another format is alt-format.
    let preferred: String = query_one(
        root,
        "SELECT l.path FROM blobs b JOIN locations l ON l.hash = b.hash
         WHERE b.preferred = 1 AND b.item_id = (SELECT id FROM items WHERE title = 'Daredevil')",
    );
    assert_eq!(preferred, "Marvel/Daredevil/Daredevil - Vol 01.cbz");
    let alt: String = query_one(
        root,
        "SELECT b.role FROM blobs b JOIN locations l ON l.hash = b.hash
         WHERE l.path LIKE '%Vol 01.pdf'",
    );
    assert_eq!(alt, "alt-format");
    // Nodes are confirmed; unused top-level tags exist, the parentless series does not.
    let unconfirmed: i64 = query_one(
        root,
        "SELECT count(*) FROM nodes WHERE status != 'confirmed'",
    );
    assert_eq!(unconfirmed, 0);
    let names: String = query_one(
        root,
        "SELECT group_concat(name, ',') FROM (SELECT name FROM nodes ORDER BY name)",
    );
    assert_eq!(
        names,
        "Daredevil,Image,Marvel,Saga,Second Publisher,Unused Press"
    );
    let by: String = query_one(root, "SELECT assigned_by FROM items WHERE title = 'Saga'");
    assert_eq!(by, "user");
    let from: String = query_one(root, "SELECT value FROM meta WHERE key = 'imported_from'");
    assert_eq!(from, "library-desk:legacy-1");

    // Filing the accepted items moves them into the hierarchy.
    let mut library = Library::open(root).unwrap();
    let plan = library.plan(&archivist_core::PlanScope::All).unwrap();
    assert!(plan.moves.iter().any(|m| m.to.starts_with("Image/Saga/")));
    library
        .apply(&plan, &NoProgress, &AtomicBool::new(false))
        .unwrap();
}

#[test]
fn ttrpg_book_types_become_categories() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "D&D/5e/Player's Handbook.pdf", b"phb");
    legacy_db(
        root,
        &Legacy {
            kind: "TTRPGs",
            hierarchy: &[("system", true), ("edition", false)],
            types: &[
                ("system", "Game system"),
                ("edition", "Edition"),
                ("book_type", "Book type"),
            ],
            tags: &[
                ("s", "system", "D&D"),
                ("e", "edition", "5e"),
                ("b", "book_type", "Core Rules"),
            ],
            editions: &[(
                "Player's Handbook",
                "",
                "Unmarked",
                &[("s", 0), ("e", 0), ("b", 0)],
                &[("D&D/5e/Player's Handbook.pdf", true)],
            )],
        },
    );
    let report = import::run(root, &NoProgress, &AtomicBool::new(false)).unwrap();
    assert_eq!(report.preset, "ttrpg");
    assert_eq!((report.items, report.accepted), (1, 1), "{report:#?}");
    let rows = items(root);
    assert_eq!(rows[0].4, "D&D/5e/Core Rules");
    assert_eq!(rows[0].3["product"], json!("Player's Handbook"));
    let label: String = query_one(root, "SELECT label FROM node_types WHERE id = 'system'");
    assert_eq!(label, "Game system");
}

#[test]
fn custom_hierarchy_and_free_tags() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "Italian/pasta.pdf", b"pasta");
    legacy_db(
        root,
        &Legacy {
            kind: "Recipes",
            hierarchy: &[("cuisine", true)],
            types: &[("cuisine", "Cuisine"), ("diet", "Diet")],
            tags: &[
                ("c", "cuisine", "Italian"),
                ("d", "diet", "Vegetarian"),
                ("u", "diet", "Vegan"),
            ],
            editions: &[(
                "Pasta",
                "",
                "Unmarked",
                &[("c", 0), ("d", 0)],
                &[("Italian/pasta.pdf", true)],
            )],
        },
    );
    let report = import::run(root, &NoProgress, &AtomicBool::new(false)).unwrap();
    assert_eq!(report.preset, "custom");
    assert_eq!(report.levels, ["cuisine"]);
    assert_eq!(report.free_types, ["diet"]);
    assert_eq!(report.filed, 1, "{report:#?}");
    let library = Library::open(root).unwrap();
    assert_eq!(library.config().schema.template, "{cuisine}/{file}");
    drop(library);
    let tags: String = query_one(
        root,
        "SELECT group_concat(n.name) FROM item_tags t JOIN nodes n ON n.id = t.node_id",
    );
    assert_eq!(tags, "Vegetarian");
    let vegan: i64 = query_one(
        root,
        "SELECT count(*) FROM nodes WHERE name = 'Vegan' AND type_id = 'diet'",
    );
    assert_eq!(vegan, 1);
}

#[test]
fn cancelled_import_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "a.cbz", b"a");
    legacy_db(
        root,
        &Legacy {
            kind: "Comics",
            hierarchy: &[("publisher", true)],
            types: &[("publisher", "Publisher")],
            tags: &[],
            editions: &[("A", "", "Unmarked", &[], &[("a.cbz", true)])],
        },
    );
    let report = import::run(root, &NoProgress, &AtomicBool::new(true)).unwrap();
    assert!(report.cancelled);
    assert!(!root.join(META_DIR).exists());
    assert!(import::detect(root).is_some());
    let plain = tempfile::tempdir().unwrap();
    assert!(import::detect(plain.path()).is_none());
    assert!(matches!(
        import::run(plain.path(), &NoProgress, &AtomicBool::new(false)),
        Err(Error::NotLegacy(_))
    ));
}
