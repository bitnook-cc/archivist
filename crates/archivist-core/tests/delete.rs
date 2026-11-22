//! Deleting a library (`Library::delete`, design §3): `.archivist/` and the search index
//! go, the user's files stay byte for byte where they were.

use archivist_core::{
    index::{self, Switch, TextIndex},
    recent, stamp, Error, Library, NoProgress, ReadOnlyLibrary, META_DIR,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

/// Every file under `root` outside `.archivist*`, with its bytes.
fn user_files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap().to_owned();
            if rel.to_string_lossy().starts_with(".archivist") {
                continue;
            }
            if entry.file_type().unwrap().is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn library() -> (tempfile::TempDir, Library) {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("Rules/Core")).unwrap();
    fs::write(dir.path().join("Rules/Core/Book.pdf"), b"%PDF-1.4 book").unwrap();
    fs::write(dir.path().join("Rules/Notes.txt"), b"my notes").unwrap();
    fs::write(dir.path().join("Comic.cbz"), b"PK not really").unwrap();
    let mut library = Library::create(dir.path(), "Doomed", "ttrpg").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    (dir, library)
}

/// Turn indexing on and create the index (an empty store) for `library`.
fn make_index(library: &Library) -> PathBuf {
    let id = &library.config().id;
    index::set_switch(
        id,
        library.root(),
        Switch {
            enabled: true,
            prompt_dismissed: true,
        },
    )
    .unwrap();
    let ro = ReadOnlyLibrary::open(library.root()).unwrap();
    let writer = TextIndex::open_writer(&ro).unwrap();
    let folder = writer.folder().path.clone();
    drop(writer);
    index::manage::touch(id, library.root()).unwrap();
    assert!(folder.is_dir());
    folder
}

fn switch_entries() -> String {
    let file = archivist_core::home::index_dir()
        .unwrap()
        .parent()
        .unwrap()
        .join(index::store::SWITCH_FILE);
    fs::read_to_string(file).unwrap_or_default()
}

#[test]
fn delete_removes_the_meta_folder_and_index_and_keeps_every_user_file() {
    let (dir, library) = library();
    let root = dir.path().to_owned();
    let id = library.config().id.clone();
    let before = user_files(&root);
    assert_eq!(before.len(), 3);
    let folder = make_index(&library);
    recent::touch(&root, "Doomed", "ttrpg", Some(3));
    assert!(recent::list()
        .iter()
        .any(|r| recent::same_root(&r.root, &root)));
    assert!(switch_entries().contains(&id));

    let report = library.delete().unwrap();

    assert!(!root.join(META_DIR).exists());
    assert!(report.leftover.is_none(), "{report:?}");
    assert!(report.meta_bytes > 0);
    assert!(report.index_bytes > 0);
    assert_eq!(report.name, "Doomed");
    // Nothing else is left beside the user's files: no renamed folder either.
    let names: Vec<String> = fs::read_dir(&root)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names.iter().all(|n| !n.starts_with(".archivist")),
        "{names:?}"
    );
    assert_eq!(user_files(&root), before);
    assert!(!folder.exists());
    assert!(!switch_entries().contains(&id));
    assert!(!recent::list()
        .iter()
        .any(|r| recent::same_root(&r.root, &root)));
    // A plain folder again: it is not a library, and it can become one.
    assert!(matches!(Library::open(&root), Err(Error::NotLibrary(_))));
    let again = Library::create(&root, "Again", "ttrpg").unwrap();
    assert_ne!(again.config().id, id);
}

#[test]
fn delete_is_refused_while_an_organize_run_is_interrupted() {
    let (dir, library) = library();
    let journal = dir.path().join(META_DIR).join("journal");
    fs::create_dir_all(&journal).unwrap();
    fs::write(
        journal.join("p1.json"),
        br#"{"format":1,"id":"p1","created":0,"finished":null,"state":"applying","mode":"move","entries":[],"items":[]}"#,
    )
    .unwrap();
    let err = library.check_delete().unwrap_err();
    assert!(
        matches!(&err, Error::DeleteOrganizePending { detail } if detail.contains("p1")),
        "{err:?}"
    );
    assert!(err.to_string().contains("finish or undo"));
    assert!(matches!(
        library.delete(),
        Err(Error::DeleteOrganizePending { .. })
    ));
    assert!(dir.path().join(META_DIR).join("library.toml").is_file());
}

#[test]
fn delete_is_refused_while_another_computer_has_the_library_open() {
    let (dir, library) = library();
    let meta = dir.path().join(META_DIR);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let foreign = stamp::MachineStamp {
        machine_id: "someone-else".into(),
        host: "OTHER-PC".into(),
        opened: now - 60,
        heartbeat: now,
    };
    fs::write(
        meta.join(stamp::STAMP_FILE),
        serde_json::to_vec(&foreign).unwrap(),
    )
    .unwrap();
    let err = library.delete().unwrap_err();
    assert!(
        matches!(&err, Error::DeleteOpenElsewhere { host, .. } if host == "OTHER-PC"),
        "{err:?}"
    );
    assert!(meta.join("library.toml").is_file());
    assert!(meta.join("catalog.sqlite3").is_file());
}

/// A link inside `.archivist/` to a folder outside is removed, never followed.
#[test]
fn delete_does_not_follow_links_out_of_the_meta_folder() {
    let (dir, library) = library();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("precious.txt"), b"keep me").unwrap();
    let link = dir.path().join(META_DIR).join("thumbs").join("escape");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    if !make_dir_link(outside.path(), &link) {
        eprintln!("skipped: cannot create a directory link here");
        return;
    }
    assert!(link.join("precious.txt").is_file());

    let report = library.delete().unwrap();
    assert!(report.leftover.is_none(), "{report:?}");
    assert!(!dir.path().join(META_DIR).exists());
    assert_eq!(
        fs::read(outside.path().join("precious.txt")).unwrap(),
        b"keep me"
    );
}

#[cfg(unix)]
fn make_dir_link(target: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

/// A junction needs no privileges on Windows.
#[cfg(windows)]
fn make_dir_link(target: &Path, link: &Path) -> bool {
    std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .output()
        .is_ok_and(|o| o.status.success())
}

#[cfg(not(any(unix, windows)))]
fn make_dir_link(_: &Path, _: &Path) -> bool {
    false
}
