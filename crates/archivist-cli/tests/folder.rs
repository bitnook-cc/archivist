//! `archivist folder`: add, list, locate and remove a library's additional folders.

use archivist_core::Library;
use std::{fs, path::Path, process::Command};

fn archivist(home: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_archivist"))
        .args(args)
        .env(archivist_core::home::HOME_ENV, home)
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8(text).unwrap())
}

#[test]
fn a_second_folder_comes_and_goes() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let (root, more, home) = (
        dir.path().join("Movies"),
        dir.path().join("Films"),
        dir.path().join("home"),
    );
    for d in [&root, &more, &home] {
        fs::create_dir_all(d).unwrap();
    }
    fs::write(more.join("Heat (1995).mkv"), "heat").unwrap();
    drop(Library::create(&root, "Movies", "movies").unwrap());
    let (lib, extra) = (root.to_str().unwrap(), more.to_str().unwrap());
    let run = |args: &[&str]| {
        let (ok, text) = archivist(&home, args);
        assert!(ok, "{args:?}: {text}");
        text
    };
    assert!(run(&["folder", "add", extra, "--dir", lib]).contains("'Films'"));
    run(&["scan", lib]);
    let list = run(&["folder", "list", "--dir", lib]);
    assert!(
        list.contains("Films: ") && list.contains("1 items"),
        "{list}"
    );
    assert!(run(&["ls", lib]).contains("Heat"));
    run(&["folder", "remove", "Films", "--dir", lib]);
    assert!(!run(&["ls", lib]).contains("Heat"));
    assert!(more.join("Heat (1995).mkv").is_file());
    let (ok, text) = archivist(&home, &["folder", "remove", "Films", "--dir", lib]);
    assert!(!ok && text.contains("no folder called"), "{text}");
}
