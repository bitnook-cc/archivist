//! Regression tests for the second review's filing findings (O1–O10): duplicates
//! outside an item's folder, journal validation and origin, recovery of dependent
//! moves by content, adopted files, cross-volume copies, link targets, unreadable and
//! stray journals, and more crash points.

use super::*;
use std::collections::BTreeMap;

/// Contents of the files in `dir` (dotfiles excluded): name → bytes.
fn contents(root: &Path, dir: &str) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(root.join(dir))
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.file_type().unwrap().is_file())
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                fs::read(e.path()).unwrap(),
            )
        })
        .filter(|(n, _)| !n.starts_with('.'))
        .collect()
}

/// Every file name in the library outside `.archivist/`, dotfiles included.
fn all_names(root: &Path) -> BTreeSet<String> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| e.file_name() != crate::META_DIR)
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

fn no_temp_files(root: &Path) -> bool {
    !all_names(root).iter().any(|n| is_temp_name(n))
}

fn meta(dir: &Path) -> PathBuf {
    dir.join(crate::META_DIR)
}

fn go() -> AtomicBool {
    AtomicBool::new(false)
}

/// Lose the journal's record of progress, as if the run died before any flush.
fn forget_progress(dir: &Path, id: &str, from: EntryState, to: EntryState) {
    let mut j = journal::load(&meta(dir), id).unwrap();
    for e in &mut j.entries {
        if e.state == from {
            e.state = to;
            e.error = None;
        }
    }
    journal::save(&meta(dir), &j).unwrap();
}

#[test]
fn o1_a_duplicate_outside_the_item_folder_plans_without_panicking() {
    // The review's repro: an identical copy in the root, the item in a subfolder.
    let (dir, mut lib) = library(
        "comics",
        &[
            ("Downloads/Comics/saga.cbz", b"same"),
            ("saga.cbz", b"same"),
        ],
    );
    let uid = assign(
        &mut lib,
        "Downloads/Comics/saga.cbz",
        &["Image", "Saga"],
        json!({"volume": 1}),
    );
    let plan = lib.plan(&PlanScope::All).unwrap();
    assert_eq!(plan.moves.len(), 1, "{plan:?}");
    assert_eq!(plan.moves[0].from, "Downloads/Comics/saga.cbz");
    assert_eq!(plan.moves[0].to, "Image/Saga/Saga v01.cbz");
    assert_eq!(plan.duplicates.len(), 1);
    assert_eq!(plan.duplicates[0].path, "saga.cbz");
    assert!(plan.items.iter().any(|i| i.uid == uid && !i.blocked));
    // The other review's repro: a long folder name and a short root name.
    let (_dir2, mut lib2) = library(
        "comics",
        &[
            ("A-very-long-folder-name/original.cbz", b"x"),
            ("z.cbz", b"x"),
        ],
    );
    assign(
        &mut lib2,
        "A-very-long-folder-name/original.cbz",
        &["Image", "Saga"],
        json!({"volume": 2}),
    );
    assert_eq!(lib2.plan(&PlanScope::All).unwrap().moves.len(), 1);
    lib.apply(&plan, &NoProgress, &go()).unwrap();
    assert!(dir.path().join("saga.cbz").is_file());
    assert!(dir.path().join("Image/Saga/Saga v01.cbz").is_file());
    assert_consistent(&lib);
}

#[test]
fn o1_duplicates_above_beside_and_below_a_multi_file_item() {
    let (dir, mut lib) = library(
        "ttrpg",
        &[
            ("Downloads/Flüche/Fluch.pdf", b"main"),
            ("Downloads/Flüche/Karten/Ä.png", b"map"),
            ("Ä.png", b"map"),                             // above
            ("Downloads/Andere/Ä.png", b"map"),            // beside
            ("Downloads/Flüche/Karten/Alt/Ä.png", b"map"), // below
        ],
    );
    let main = uid_at(&lib, "Downloads/Flüche/Fluch.pdf");
    let map = uid_at(&lib, "Downloads/Flüche/Karten/Ä.png");
    assert_eq!(map, uid_at(&lib, "Ä.png"), "one blob, one item");
    lib.catalog_mut().item_join(&main, &[map.as_str()]).unwrap();
    lib.item_assign_path(
        &main,
        &["D&D", "5e", "Adventures", "Flüche"],
        serde_json::Map::new(),
    )
    .unwrap();
    let plan = lib.plan(&PlanScope::All).unwrap();
    let moves: BTreeSet<(&str, &str)> = plan
        .moves
        .iter()
        .map(|m| (m.from.as_str(), m.to.as_str()))
        .collect();
    assert_eq!(
        moves,
        BTreeSet::from([
            (
                "Downloads/Flüche/Fluch.pdf",
                "D&D/5e/Adventures/Flüche/Fluch.pdf"
            ),
            (
                "Downloads/Flüche/Karten/Ä.png",
                "D&D/5e/Adventures/Flüche/Karten/Ä.png"
            ),
        ])
    );
    let dups: BTreeSet<&str> = plan.duplicates.iter().map(|d| d.path.as_str()).collect();
    assert_eq!(
        dups,
        BTreeSet::from([
            "Ä.png",
            "Downloads/Andere/Ä.png",
            "Downloads/Flüche/Karten/Alt/Ä.png"
        ])
    );
    let report = lib.apply(&plan, &NoProgress, &go()).unwrap();
    assert!(report.failed.is_empty(), "{report:?}");
    assert!(dir.path().join("Ä.png").is_file());
    assert_consistent(&lib);
}

/// Two files swapped (`v01` ↔ `v03`): three renames through a temporary name.
fn swap_fixture() -> (TempDir, Library) {
    let (dir, mut lib) = library(
        "comics",
        &[
            ("Image/Saga/Saga v01.cbz", b"one"),
            ("Image/Saga/Saga v03.cbz", b"two"),
        ],
    );
    assign(
        &mut lib,
        "Image/Saga/Saga v01.cbz",
        &["Image", "Saga"],
        json!({"volume": 3}),
    );
    assign(
        &mut lib,
        "Image/Saga/Saga v03.cbz",
        &["Image", "Saga"],
        json!({"volume": 1}),
    );
    (dir, lib)
}

/// A three-step chain: `v03→v04`, `v02→v03`, `v01→v02`.
fn chain_fixture() -> (TempDir, Library) {
    let (dir, mut lib) = library(
        "comics",
        &[
            ("Image/Saga/Saga v01.cbz", b"one"),
            ("Image/Saga/Saga v02.cbz", b"two"),
            ("Image/Saga/Saga v03.cbz", b"three"),
        ],
    );
    for (n, v) in [(1, 2), (2, 3), (3, 4)] {
        assign(
            &mut lib,
            &format!("Image/Saga/Saga v0{n}.cbz"),
            &["Image", "Saga"],
            json!({ "volume": v }),
        );
    }
    (dir, lib)
}

type Files = &'static [(&'static str, &'static [u8])];

fn expect(root: &Path, files: Files, case: &str) {
    let want: BTreeMap<String, Vec<u8>> = files
        .iter()
        .map(|(n, c)| ((*n).to_owned(), c.to_vec()))
        .collect();
    assert_eq!(contents(root, "Image/Saga"), want, "{case}");
    assert!(no_temp_files(root), "{case}: {:?}", all_names(root));
}

/// Interrupt the plan after every rename (with the journal as written, and with its
/// progress lost), then check resume (and undo) or rollback by names and contents.
fn interrupt_everywhere(
    fixture: fn() -> (TempDir, Library),
    renames: usize,
    original: Files,
    applied: Files,
) {
    for crash in 0..renames {
        for forget in [false, true] {
            for by_resume in [true, false] {
                let case = format!(
                    "crash after rename {}, forget {forget}, resume {by_resume}",
                    crash + 1
                );
                let (dir, mut lib) = fixture();
                let plan = lib.plan(&PlanScope::All).unwrap();
                assert_eq!(order_steps(&plan.id, &plan.moves).len(), renames, "{case}");
                CRASH_AFTER.with(|c| c.set(Some(crash)));
                assert!(lib.apply(&plan, &NoProgress, &go()).is_err(), "{case}");
                drop(lib);
                if forget {
                    forget_progress(dir.path(), &plan.id, EntryState::Done, EntryState::Pending);
                }
                let mut lib = Library::open(dir.path()).unwrap();
                if by_resume {
                    let report = lib.journal_resume(&plan.id, &NoProgress, &go()).unwrap();
                    assert!(report.failed.is_empty(), "{case}: {report:?}");
                    assert_eq!(report.state, Some(JournalState::Complete), "{case}");
                    expect(dir.path(), applied, &case);
                    assert_consistent(&lib);
                    let undo = lib.undo(&plan.id, &NoProgress, &go()).unwrap();
                    assert!(undo.failed.is_empty(), "{case}: {undo:?}");
                    assert_eq!(undo.state, Some(JournalState::Undone), "{case}");
                    expect(dir.path(), original, &case);
                } else {
                    let report = lib.journal_rollback(&plan.id, &NoProgress, &go()).unwrap();
                    assert!(report.failed.is_empty(), "{case}: {report:?}");
                    assert_eq!(report.state, Some(JournalState::Undone), "{case}");
                    expect(dir.path(), original, &case);
                }
                assert_consistent(&lib);
                assert!(lib.pending_journals().unwrap().is_empty(), "{case}");
            }
        }
    }
}

#[test]
fn o3_an_interrupted_swap_keeps_undo() {
    interrupt_everywhere(
        swap_fixture,
        3,
        &[("Saga v01.cbz", b"one"), ("Saga v03.cbz", b"two")],
        &[("Saga v01.cbz", b"two"), ("Saga v03.cbz", b"one")],
    );
}

#[test]
fn o3_an_interrupted_chain_is_reversed_completely() {
    interrupt_everywhere(
        chain_fixture,
        3,
        &[
            ("Saga v01.cbz", b"one"),
            ("Saga v02.cbz", b"two"),
            ("Saga v03.cbz", b"three"),
        ],
        &[
            ("Saga v02.cbz", b"one"),
            ("Saga v03.cbz", b"two"),
            ("Saga v04.cbz", b"three"),
        ],
    );
}

#[test]
fn o3_an_interrupted_undo_of_a_swap_resumes_and_rolls_back() {
    let original: Files = &[("Saga v01.cbz", b"one"), ("Saga v03.cbz", b"two")];
    let applied: Files = &[("Saga v01.cbz", b"two"), ("Saga v03.cbz", b"one")];
    for crash in 0..3 {
        for forget in [false, true] {
            for by_resume in [true, false] {
                let case = format!(
                    "crash after rename {}, forget {forget}, resume {by_resume}",
                    crash + 1
                );
                let (dir, mut lib) = swap_fixture();
                let plan = lib.plan(&PlanScope::All).unwrap();
                lib.apply(&plan, &NoProgress, &go()).unwrap();
                CRASH_AFTER.with(|c| c.set(Some(crash)));
                assert!(lib.undo(&plan.id, &NoProgress, &go()).is_err(), "{case}");
                drop(lib);
                if forget {
                    forget_progress(dir.path(), &plan.id, EntryState::Undone, EntryState::Done);
                }
                let mut lib = Library::open(dir.path()).unwrap();
                if by_resume {
                    let r = lib.journal_resume(&plan.id, &NoProgress, &go()).unwrap();
                    assert!(r.failed.is_empty(), "{case}: {r:?}");
                    assert_eq!(r.state, Some(JournalState::Undone), "{case}");
                    expect(dir.path(), original, &case);
                } else {
                    let r = lib.journal_rollback(&plan.id, &NoProgress, &go()).unwrap();
                    assert!(r.failed.is_empty(), "{case}: {r:?}");
                    assert_eq!(r.state, Some(JournalState::Complete), "{case}");
                    expect(dir.path(), applied, &case);
                }
                assert_consistent(&lib);
            }
        }
    }
}

#[test]
fn o4_resume_never_deletes_a_source_because_an_identical_file_appeared() {
    let (dir, mut lib) = library(
        "comics",
        &[
            ("Downloads/Saga v01.cbz", b"saga one"),
            ("Downloads/Saga v02.cbz", b"saga two"),
        ],
    );
    for v in [1, 2] {
        assign(
            &mut lib,
            &format!("Downloads/Saga v0{v}.cbz"),
            &["Image", "Saga"],
            json!({ "volume": v }),
        );
    }
    let plan = lib.plan(&PlanScope::All).unwrap();
    let pending = plan.moves[1].clone();
    // Interrupted after the first move; the second is still pending.
    CRASH_AFTER.with(|c| c.set(Some(0)));
    assert!(lib.apply(&plan, &NoProgress, &go()).is_err());
    // A sync client puts an identical file at the pending move's target.
    let bytes = fs::read(dir.path().join(&pending.from)).unwrap();
    write(dir.path(), &pending.to, &bytes);
    let report = lib.journal_resume(&plan.id, &NoProgress, &go()).unwrap();
    assert_eq!(report.moved, 0, "{report:?}");
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert!(report.failed[0].1.contains("same content"), "{report:?}");
    assert!(dir.path().join(&pending.from).is_file(), "source kept");
    assert!(
        dir.path().join(&pending.to).is_file(),
        "the other file kept"
    );
}

#[test]
fn o6_cross_volume_moves_apply_undo_and_leave_nothing_behind() {
    let (dir, mut lib) = crash_fixture();
    fsops::FORCE_CROSS_DEVICE.with(|f| f.set(true));
    let report = apply(&mut lib);
    assert!(report.failed.is_empty(), "{report:?}");
    assert_eq!(report.moved, 5);
    assert!(no_temp_files(dir.path()));
    assert_consistent(&lib);
    let id = lib.last_undoable().unwrap().unwrap();
    let undo = lib.undo(&id, &NoProgress, &go()).unwrap();
    fsops::FORCE_CROSS_DEVICE.with(|f| f.set(false));
    assert_eq!(undo.state, Some(JournalState::Undone), "{undo:?}");
    assert!(no_temp_files(dir.path()));
    assert_eq!(disk_files(dir.path()).len(), 5);
    assert_consistent(&lib);
}

#[test]
fn o6_an_interrupted_cross_volume_copy_is_cleaned_up_or_finished() {
    for (point, resume) in [
        ("after_copy", true),
        ("after_copy", false),
        ("after_publish", true),
        ("after_publish", false),
    ] {
        let case = format!("{point}, resume {resume}");
        let (dir, mut lib) = crash_fixture();
        let plan = lib.plan(&PlanScope::All).unwrap();
        fsops::FORCE_CROSS_DEVICE.with(|f| f.set(true));
        CRASH_AT.with(|c| c.set(Some((point, 1))));
        assert!(lib.apply(&plan, &NoProgress, &go()).is_err(), "{case}");
        let names = all_names(dir.path());
        if point == "after_copy" {
            assert!(
                names.iter().any(|n| n.starts_with(".archivist-part-")),
                "{case}: {names:?}"
            );
        } else {
            // Published, source not yet deleted: both exist.
            assert!(dir.path().join("in/2.cbz").is_file(), "{case}");
            assert!(
                dir.path().join("Image/Saga/Saga v02.cbz").is_file(),
                "{case}"
            );
        }
        drop(lib);
        let mut lib = Library::open(dir.path()).unwrap();
        let report = if resume {
            lib.journal_resume(&plan.id, &NoProgress, &go())
        } else {
            lib.journal_rollback(&plan.id, &NoProgress, &go())
        }
        .unwrap();
        fsops::FORCE_CROSS_DEVICE.with(|f| f.set(false));
        assert!(report.failed.is_empty(), "{case}: {report:?}");
        assert!(
            no_temp_files(dir.path()),
            "{case}: {:?}",
            all_names(dir.path())
        );
        let files = disk_files(dir.path());
        assert_eq!(files.len(), 5, "{case}: {files:?}");
        let folder = if resume { "Image/Saga/" } else { "in/" };
        assert!(
            files.iter().all(|f| f.starts_with(folder)),
            "{case}: {files:?}"
        );
        assert_consistent(&lib);
    }
}

#[cfg(windows)]
#[test]
fn o6_a_source_that_cannot_be_deleted_takes_the_copy_back() {
    use std::os::windows::fs::OpenOptionsExt;
    let (dir, mut lib) = library("comics", &[("in/a.cbz", b"aaa")]);
    assign(
        &mut lib,
        "in/a.cbz",
        &["Image", "Saga"],
        json!({"volume": 1}),
    );
    let plan = lib.plan(&PlanScope::All).unwrap();
    // Readable (so it can be copied), but not deletable.
    let held = fs::File::options()
        .read(true)
        .share_mode(1) // FILE_SHARE_READ
        .open(dir.path().join("in/a.cbz"))
        .unwrap();
    fsops::FORCE_CROSS_DEVICE.with(|f| f.set(true));
    let report = lib.apply(&plan, &NoProgress, &go()).unwrap();
    fsops::FORCE_CROSS_DEVICE.with(|f| f.set(false));
    drop(held);
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert!(
        report.failed[0].1.contains("nothing was moved"),
        "{report:?}"
    );
    assert!(!dir.path().join("Image/Saga/Saga v01.cbz").exists());
    assert!(no_temp_files(dir.path()));
    assert_consistent(&lib);
}

/// Write a journal file by hand.
fn write_journal(dir: &Path, name: &str, journal: &Journal) {
    let folder = meta(dir).join(journal::JOURNAL_DIR);
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join(format!("{name}.json")),
        serde_json::to_vec_pretty(journal).unwrap(),
    )
    .unwrap();
}

#[test]
fn o2_journals_with_paths_outside_the_library_are_refused() {
    let (dir, mut lib) = crash_fixture();
    let id = crash_during_apply(&mut lib, 1);
    let good = journal::load(&meta(dir.path()), &id).unwrap();
    drop(lib);
    let outside = dir.path().parent().unwrap().join(format!(
        "{}-outside.cbz",
        dir.path().file_name().unwrap().to_string_lossy()
    ));
    let targets = vec![
        format!("../{}", outside.file_name().unwrap().to_string_lossy()),
        ".archivist/catalog.db".to_owned(),
        "a/../../x.cbz".to_owned(),
        outside.to_string_lossy().replace('\\', "/"),
    ];
    for target in targets {
        let mut bad = good.clone();
        let pending = bad
            .entries
            .iter_mut()
            .find(|e| e.state == EntryState::Pending)
            .unwrap();
        pending.to = target.clone();
        write_journal(dir.path(), &id, &bad);
        let mut lib = Library::open(dir.path()).unwrap();
        let err = lib.journal_resume(&id, &NoProgress, &go()).unwrap_err();
        assert!(matches!(err, Error::InvalidJournal(_)), "{target}: {err}");
        let scan = lib.scan(&NoProgress, &go());
        assert!(
            matches!(scan, Err(Error::InvalidJournal(ref m)) if m.contains(&format!("{id}.json"))),
            "{target}: work is blocked and the file named"
        );
        assert!(!outside.exists(), "{target}");
        let pending = lib.pending_journals().unwrap();
        assert!(pending
            .iter()
            .any(|p| p.summary.contains(&format!("{id}.json"))));
    }
    // The real journal back: resume works.
    write_journal(dir.path(), &id, &good);
    let mut lib = Library::open(dir.path()).unwrap();
    let report = lib.journal_resume(&id, &NoProgress, &go()).unwrap();
    assert_eq!(report.state, Some(JournalState::Complete));
}

#[test]
fn o2_foreign_journals_need_confirmation_and_other_libraries_are_refused() {
    let (dir, mut lib) = crash_fixture();
    let id = crash_during_apply(&mut lib, 1);
    let good = journal::load(&meta(dir.path()), &id).unwrap();
    assert_eq!(good.library_id.as_deref(), Some(lib.config().id.as_str()));
    assert_eq!(good.machine_id.as_deref(), Some(crate::stamp::machine_id()));
    // Written on another computer.
    let mut foreign = good.clone();
    foreign.machine_id = Some("another-machine".into());
    foreign.host = Some("STUDIO-PC".into());
    write_journal(dir.path(), &id, &foreign);
    for rollback in [false, true] {
        let err = if rollback {
            lib.journal_rollback(&id, &NoProgress, &go())
        } else {
            lib.journal_resume(&id, &NoProgress, &go())
        }
        .unwrap_err();
        assert!(
            matches!(err, Error::JournalForeign { ref host, .. } if host.as_deref() == Some("STUDIO-PC")),
            "{err}"
        );
    }
    // Another library's journal is never run, not even after adopting.
    let mut other = good.clone();
    other.library_id = Some("someone-else".into());
    write_journal(dir.path(), &id, &other);
    assert!(matches!(
        lib.journal_adopt(&id),
        Err(Error::InvalidJournal(_))
    ));
    assert!(matches!(
        lib.journal_resume(&id, &NoProgress, &go()),
        Err(Error::InvalidJournal(_))
    ));
    // Confirmed: adopted, then resumed.
    write_journal(dir.path(), &id, &foreign);
    lib.journal_adopt(&id).unwrap();
    let report = lib.journal_resume(&id, &NoProgress, &go()).unwrap();
    assert_eq!(report.state, Some(JournalState::Complete));
    assert_consistent(&lib);
}

#[test]
fn o8_conflict_copies_are_ignored_and_unreadable_journals_block() {
    let (dir, mut lib) = crash_fixture();
    let id = crash_during_apply(&mut lib, 1);
    let file = |name: &str| meta(dir.path()).join(journal::JOURNAL_DIR).join(name);
    let interrupted = fs::read(file(&format!("{id}.json"))).unwrap();
    lib.journal_resume(&id, &NoProgress, &go()).unwrap();
    // A sync client's conflict copy of the journal as it was while interrupted.
    let copy = format!("{id} (conflicted copy).json");
    fs::write(file(&copy), &interrupted).unwrap();
    drop(lib);
    let mut lib = Library::open(dir.path()).unwrap();
    assert!(lib.pending_journals().unwrap().is_empty());
    assert_eq!(lib.stray_journals().unwrap(), std::slice::from_ref(&copy));
    scan(&mut lib);
    assert!(lib.history_list().unwrap().iter().all(|h| h.id == id));

    // An unreadable journal (truncated, or written by a newer version) blocks work and
    // names the file.
    let name = "20991231-000000-deadbeef.json";
    let mut newer: serde_json::Value = serde_json::from_slice(&interrupted).unwrap();
    newer["format"] = json!(journal::JOURNAL_FORMAT + 1);
    newer["id"] = json!("20991231-000000-deadbeef");
    for text in [
        b"{ \"format\": 1, \"id\"".to_vec(),
        serde_json::to_vec(&newer).unwrap(),
    ] {
        fs::write(file(name), &text).unwrap();
        drop(lib);
        lib = Library::open(dir.path()).unwrap();
        let blocked =
            |r: Result<()>| matches!(r, Err(Error::InvalidJournal(ref m)) if m.contains(name));
        assert!(blocked(lib.scan(&NoProgress, &go()).map(|_| ())));
        let plan = lib.plan(&PlanScope::All).unwrap();
        assert!(blocked(lib.apply(&plan, &NoProgress, &go()).map(|_| ())));
        assert!(blocked(lib.undo(&id, &NoProgress, &go()).map(|_| ())));
        let pending = lib.pending_journals().unwrap();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].summary.contains(name), "{pending:?}");
        fs::remove_file(file(name)).unwrap();
    }
}

#[test]
fn o9_undoing_an_older_plan_leaves_items_it_did_not_move_alone() {
    let (dir, mut lib) = library("comics", &[("in/1.cbz", b"one"), ("in/2.cbz", b"two")]);
    assign(
        &mut lib,
        "in/1.cbz",
        &["Image", "Saga"],
        json!({"volume": 1}),
    );
    let y = assign(
        &mut lib,
        "in/2.cbz",
        &["Image", "Saga"],
        json!({"volume": 2}),
    );
    let first = lib.plan(&PlanScope::All).unwrap();
    // The first file's move fails: it changed after planning.
    fs::write(dir.path().join("in/1.cbz"), b"one, edited").unwrap();
    let report = lib.apply(&first, &NoProgress, &go()).unwrap();
    assert_eq!(report.failed.len(), 1);
    // A later plan files it.
    scan(&mut lib);
    let x = uid_at(&lib, "in/1.cbz");
    if status(&lib, &x) != "accepted" {
        lib.item_assign_path(
            &x,
            &["Image", "Saga"],
            json!({"volume": 1}).as_object().unwrap().clone(),
        )
        .unwrap();
    }
    let report = apply(&mut lib);
    assert!(report.failed.is_empty(), "{report:?}");
    assert_eq!(status(&lib, &x), "filed");
    // Undoing the first plan restores the second file's item only.
    let undo = lib.undo(&first.id, &NoProgress, &go()).unwrap();
    assert_eq!(undo.items_restored, 1, "{undo:?}");
    assert_eq!(status(&lib, &y), "accepted");
    assert_eq!(status(&lib, &x), "filed");
}

/// Make `link` a directory link (symlink, else a junction on Windows) to `target`.
fn dir_link(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(target, link).is_ok()
            || std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .is_ok_and(|o| o.status.success())
    }
}

#[test]
fn o7_targets_through_links_nested_libraries_or_ignored_folders_are_blocked() {
    let outside = tempfile::tempdir().unwrap();
    let (dir, mut lib) = library(
        "comics",
        &[("in/a.cbz", b"a"), ("in/b.cbz", b"b"), ("in/c.cbz", b"c")],
    );
    let linked = dir_link(outside.path(), &dir.path().join("Marvel"));
    assert!(
        linked || !cfg!(windows),
        "junctions need no privileges on Windows"
    );
    let a = assign(
        &mut lib,
        "in/a.cbz",
        &["Marvel", "X-Men"],
        json!({"volume": 1}),
    );
    // A nested library.
    fs::create_dir_all(dir.path().join("Nested").join(crate::META_DIR)).unwrap();
    let b = assign(
        &mut lib,
        "in/b.cbz",
        &["Nested", "Saga"],
        json!({"volume": 1}),
    );
    // An ignored folder.
    let mut config = lib.config().clone();
    config.scan.ignore.push("Hidden".into());
    lib.save_config(config).unwrap();
    let c = assign(
        &mut lib,
        "in/c.cbz",
        &["Hidden", "Saga"],
        json!({"volume": 1}),
    );
    let plan = lib.plan(&PlanScope::All).unwrap();
    let blocked: BTreeSet<&str> = plan
        .items
        .iter()
        .filter(|i| i.blocked)
        .map(|i| i.uid.as_str())
        .collect();
    let mut want = BTreeSet::from([b.as_str(), c.as_str()]);
    if linked {
        want.insert(a.as_str());
        assert!(plan
            .collisions
            .iter()
            .any(|c| c.reason.contains("link") && c.items == [a.clone()]));
    }
    assert_eq!(blocked, want, "{:?}", plan.collisions);
    apply(&mut lib);
    assert!(fs::read_dir(outside.path()).unwrap().next().is_none());
    assert!(dir.path().join("in/b.cbz").is_file());
    assert!(dir.path().join("in/c.cbz").is_file());
}

#[test]
fn o10_the_flush_boundary_and_a_crash_after_the_catalog_commit() {
    let files: Vec<(String, Vec<u8>)> = (1..=40)
        .map(|n| (format!("in/{n}.cbz"), format!("content {n}").into_bytes()))
        .collect();
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_slice()))
        .collect();
    for (after_rename, after_catalog) in [(Some(34), None), (None, Some(33))] {
        let (dir, mut lib) = library("comics", &refs);
        for n in 1..=40 {
            assign(
                &mut lib,
                &format!("in/{n}.cbz"),
                &["Image", "Saga"],
                json!({ "volume": n }),
            );
        }
        let plan = lib.plan(&PlanScope::All).unwrap();
        CRASH_AFTER.with(|c| c.set(after_rename));
        CRASH_AT.with(|c| c.set(after_catalog.map(|n| ("after_catalog", n))));
        assert!(lib.apply(&plan, &NoProgress, &go()).is_err());
        let recorded = journal::load(&meta(dir.path()), &plan.id)
            .unwrap()
            .entries
            .iter()
            .filter(|e| e.state == EntryState::Done)
            .count();
        assert_eq!(recorded, FLUSH_EVERY, "flushed at the boundary");
        drop(lib);
        let mut lib = Library::open(dir.path()).unwrap();
        let report = lib.journal_resume(&plan.id, &NoProgress, &go()).unwrap();
        assert!(report.failed.is_empty(), "{report:?}");
        assert_eq!(report.items_filed, 40);
        assert_eq!(disk_files(dir.path()).len(), 40);
        assert_consistent(&lib);
    }
}

#[test]
fn o10_crashes_in_finish_during_rollback_and_again_on_resume() {
    // In finish: statuses committed, journal not finished.
    let (dir, mut lib) = crash_fixture();
    let plan = lib.plan(&PlanScope::All).unwrap();
    CRASH_AT.with(|c| c.set(Some(("in_finish", 0))));
    assert!(lib.apply(&plan, &NoProgress, &go()).is_err());
    drop(lib);
    let mut lib = Library::open(dir.path()).unwrap();
    let report = lib.journal_resume(&plan.id, &NoProgress, &go()).unwrap();
    assert_eq!(report.state, Some(JournalState::Complete));
    let uid = uid_at(&lib, "Image/Saga/Saga v01.cbz");
    assert_eq!(status(&lib, &uid), "filed");
    assert_consistent(&lib);

    // During rollback, then again on resuming that rollback.
    let (dir, mut lib) = crash_fixture();
    let id = crash_during_apply(&mut lib, 3);
    CRASH_AFTER.with(|c| c.set(Some(1)));
    assert!(lib.journal_rollback(&id, &NoProgress, &go()).is_err());
    CRASH_AFTER.with(|c| c.set(Some(0)));
    assert!(lib.journal_resume(&id, &NoProgress, &go()).is_err());
    drop(lib);
    let mut lib = Library::open(dir.path()).unwrap();
    let report = lib.journal_resume(&id, &NoProgress, &go()).unwrap();
    assert_eq!(report.state, Some(JournalState::Undone), "{report:?}");
    for n in 1..=5 {
        assert!(dir.path().join(format!("in/{n}.cbz")).is_file());
    }
    assert_consistent(&lib);

    // Twice on resume of an apply.
    let (dir, mut lib) = crash_fixture();
    let id = crash_during_apply(&mut lib, 1);
    CRASH_AFTER.with(|c| c.set(Some(0)));
    assert!(lib.journal_resume(&id, &NoProgress, &go()).is_err());
    drop(lib);
    let mut lib = Library::open(dir.path()).unwrap();
    let report = lib.journal_resume(&id, &NoProgress, &go()).unwrap();
    assert_eq!(report.state, Some(JournalState::Complete));
    assert_eq!(disk_files(dir.path()).len(), 5);
    assert_consistent(&lib);
}
