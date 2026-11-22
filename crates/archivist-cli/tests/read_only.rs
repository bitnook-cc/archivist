//! Commands that only read the catalog use the read-only library handle, so they run
//! while the library is open elsewhere (here: in this test process, holding the lock
//! and the machine stamp, as the app does).

use archivist_core::{Library, NoProgress};
use std::{fs, path::Path, process::Command, sync::atomic::AtomicBool};

fn archivist(args: &[&str], dir: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_archivist"))
        .args(args)
        .arg(dir)
        .output()
        .unwrap()
}

#[test]
fn reading_commands_work_while_the_library_is_open_elsewhere() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("A.pdf"), b"%PDF-1.4 a").unwrap();
    let mut library = Library::create(dir.path(), "Test", "ttrpg").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();

    let ls = archivist(&["ls", "--json"], dir.path());
    assert!(
        ls.status.success(),
        "{}",
        String::from_utf8_lossy(&ls.stderr)
    );
    let items: serde_json::Value = serde_json::from_slice(&ls.stdout).unwrap();
    assert_eq!(items.as_array().unwrap().len(), 1);

    for command in ["info", "stats", "dups", "tree", "suggestions", "history"] {
        let out = archivist(&[command, "--json"], dir.path());
        assert!(
            out.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // The writer commits; the next command sees it.
    fs::write(dir.path().join("B.pdf"), b"%PDF-1.4 b").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let stats = archivist(&["stats", "--json"], dir.path());
    let stats: serde_json::Value = serde_json::from_slice(&stats.stdout).unwrap();
    assert_eq!(stats["items"], 2);

    // Writing commands still take the lock, and wait for the library.
    let scan = archivist(&["scan"], dir.path());
    assert!(!scan.status.success());
    library.ensure_owner().unwrap();
}

/// What only a writing open can do (here: clear an interrupted restore) is done by a
/// writing open first when the library is free; while it is open elsewhere, the
/// command explains instead.
#[test]
fn a_pending_restore_is_finished_first_when_the_library_is_free() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("A.pdf"), b"%PDF-1.4 a").unwrap();
    let mut library = Library::create(dir.path(), "Test", "ttrpg").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let marker = dir
        .path()
        .join(archivist_core::META_DIR)
        .join(archivist_core::backup::RESTORE_MARKER);

    // Open elsewhere: refused with the read-only handle's explanation.
    fs::write(&marker, b"{}").unwrap();
    let ls = archivist(&["ls"], dir.path());
    assert!(!ls.status.success());
    let stderr = String::from_utf8_lossy(&ls.stderr);
    assert!(stderr.contains("finish the restore"), "{stderr}");
    assert!(marker.exists());

    // Free: the writing open finishes it, then the command reads.
    drop(library);
    let ls = archivist(&["ls", "--json"], dir.path());
    assert!(
        ls.status.success(),
        "{}",
        String::from_utf8_lossy(&ls.stderr)
    );
    assert!(!marker.exists());
    let items: serde_json::Value = serde_json::from_slice(&ls.stdout).unwrap();
    assert_eq!(items.as_array().unwrap().len(), 1);
}

/// `ls` shows a folder of images as one item with its image count.
#[test]
fn ls_shows_a_folder_of_images_with_its_count() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("Art/Moebius")).unwrap();
    for name in ["p1.png", "p2.png", "p3.png"] {
        fs::write(dir.path().join("Art/Moebius").join(name), name).unwrap();
    }
    let mut library = Library::create(dir.path(), "Test", "ttrpg").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    library
        .analyze(&NoProgress, &AtomicBool::new(false))
        .unwrap();
    drop(library);

    let ls = archivist(&["ls"], dir.path());
    assert!(
        ls.status.success(),
        "{}",
        String::from_utf8_lossy(&ls.stderr)
    );
    let text = String::from_utf8_lossy(&ls.stdout);
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(text.contains("Moebius  (3 images)"), "{text}");
    let ls = archivist(&["ls", "--json"], dir.path());
    let items: serde_json::Value = serde_json::from_slice(&ls.stdout).unwrap();
    assert_eq!(items[0]["images"], 3);
}
