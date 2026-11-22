//! `archivist delete-library`: asks first (refusing without a terminal), takes the
//! library lock like other writing commands, and leaves the user's files alone.

use archivist_core::{Library, NoProgress, META_DIR};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    sync::atomic::AtomicBool,
};

fn archivist(args: &[&str], dir: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_archivist"))
        .arg("delete-library")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn library() -> tempfile::TempDir {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("A.pdf"), b"%PDF-1.4 a").unwrap();
    let mut library = Library::create(dir.path(), "Test", "ttrpg").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    dir
}

#[test]
fn without_yes_and_without_a_terminal_nothing_is_deleted() {
    let dir = library();
    let out = archivist(&[], dir.path());
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--yes"), "{stderr}");
    assert!(dir.path().join(META_DIR).join("library.toml").is_file());
}

#[test]
fn yes_deletes_the_library_and_keeps_the_files() {
    let dir = library();
    let out = archivist(&["--yes"], dir.path());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Deleted the library 'Test'"), "{stdout}");
    assert!(!dir.path().join(META_DIR).exists());
    assert_eq!(fs::read(dir.path().join("A.pdf")).unwrap(), b"%PDF-1.4 a");
}

#[test]
fn refused_while_the_library_is_open_elsewhere() {
    let dir = library();
    let open = Library::open(dir.path()).unwrap();
    let out = archivist(&["--yes"], dir.path());
    assert!(!out.status.success());
    assert!(dir.path().join(META_DIR).join("library.toml").is_file());
    drop(open);
}
