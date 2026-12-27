//! File operations for filing (design §8): no-replace renames, verified cross-device
//! moves, retries for locked files, long Windows paths and empty-folder cleanup.
//!
//! No-replace renames need the platform APIs: `renamex_np(RENAME_EXCL)` on macOS,
//! `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING` on Windows, and `link` + `unlink`
//! elsewhere. These are the only `unsafe` blocks in the workspace.

use crate::{
    folders::{self, Roots},
    hash::ContentHash,
    scan::hasher,
    META_DIR,
};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

/// Waits before retrying a file another process holds open (Windows).
const LOCK_RETRIES: [Duration; 3] = [
    Duration::from_millis(100),
    Duration::from_millis(250),
    Duration::from_millis(500),
];

/// Prefix of the file name of a partial copy during a cross-device move
/// (`.archivist-part-<random>.tmp` in the target's folder): a dotfile, so scans never
/// catalog it, and a filing temporary name, so scans report a leftover one.
const PART_PREFIX: &str = ".archivist-part-";

/// Whether `rel` is a safe library-relative path (`/`-separated): not empty, every
/// part one plain name (no `.`/`..`, no absolute, drive or UNC part, no `\` or `:` on
/// Windows, no NUL), and nothing inside a `.archivist` folder (any part, any case).
/// The first part may name an additional folder of the library ([`folders::split`]).
/// Journals and catalog paths must pass this before they reach the disk (review O2).
pub(crate) fn is_safe_rel(rel: &str) -> bool {
    let (prefix, inside) = folders::split(rel);
    if !prefix.is_empty() {
        return folders::valid_name(prefix.trim_end_matches(':'))
            && (inside.is_empty() || is_safe_rel_inside(inside));
    }
    is_safe_rel_inside(rel)
}

fn is_safe_rel_inside(rel: &str) -> bool {
    if rel.is_empty() || rel.contains('\0') || (cfg!(windows) && rel.contains(':')) {
        return false;
    }
    rel.split('/').all(|part| {
        let mut comps = Path::new(part).components();
        match (comps.next(), comps.next()) {
            (Some(std::path::Component::Normal(c)), None) => {
                c == std::ffi::OsStr::new(part) && !part.eq_ignore_ascii_case(META_DIR)
            }
            _ => false,
        }
    })
}

/// Absolute path of the catalog path `rel` in the library's folders (`""` is the library
/// folder itself); `InvalidInput` unless `rel` [`is_safe_rel`], `NotFound` when it is in an
/// additional folder that is not set up on this computer.
pub(crate) fn try_abs_path(roots: &Roots, rel: &str) -> io::Result<PathBuf> {
    if rel.is_empty() {
        return Ok(roots.main().to_path_buf());
    }
    if !is_safe_rel(rel) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing the path {rel:?}: it is not a plain path inside the library"),
        ));
    }
    let (prefix, inside) = folders::split(rel);
    let mut path = roots.base(prefix)?.to_path_buf();
    for part in inside.split('/').filter(|p| !p.is_empty()) {
        path.push(part);
    }
    Ok(path)
}

/// Absolute path of the catalog path `rel` (`/`-separated) on this computer. A path that
/// is not [`is_safe_rel`] is refused: the result then contains a NUL, so every file
/// operation on it fails (`InvalidInput`) instead of reaching outside the library.
/// Code that can report the reason uses [`try_abs_path`].
pub(crate) fn abs_path(roots: &Roots, rel: &str) -> PathBuf {
    try_abs_path(roots, rel).unwrap_or_else(|_| roots.main().join(META_DIR).join("refused\0path"))
}

/// `path` in a form the Windows API accepts beyond `MAX_PATH` (`\\?\C:\…`,
/// `\\?\UNC\server\share\…`). Only absolute paths are converted. A no-op elsewhere.
pub(crate) fn long_path(path: &Path) -> PathBuf {
    if cfg!(windows) {
        let text = path.as_os_str().to_string_lossy();
        if text.starts_with(r"\\?\") || !path.is_absolute() {
            return path.to_path_buf();
        }
        let text = text.replace('/', "\\");
        if let Some(unc) = text.strip_prefix(r"\\") {
            return PathBuf::from(format!(r"\\?\UNC\{unc}"));
        }
        return PathBuf::from(format!(r"\\?\{text}"));
    }
    path.to_path_buf()
}

/// Flush a directory's entries to disk (Unix). Windows has no directory handles in
/// std; NTFS journals metadata itself. Errors are ignored: this is best effort.
pub(crate) fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Windows error codes / errno values that need special handling.
fn os_code(error: &io::Error) -> Option<i32> {
    error.raw_os_error()
}

/// The source and target are on different volumes.
pub(crate) fn is_cross_device(error: &io::Error) -> bool {
    if cfg!(windows) {
        os_code(error) == Some(17) // ERROR_NOT_SAME_DEVICE
    } else {
        os_code(error) == Some(18) // EXDEV
    }
}

/// Another process holds the file open (Windows sharing or lock violation).
pub(crate) fn is_locked(error: &io::Error) -> bool {
    cfg!(windows) && matches!(os_code(error), Some(32 | 33))
}

/// The target already exists.
pub(crate) fn is_exists(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::AlreadyExists
        || (cfg!(windows) && matches!(os_code(error), Some(80 | 183))) // FILE_EXISTS, ALREADY_EXISTS
}

/// Rename `from` to `to`, failing with `AlreadyExists` if `to` exists.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn rename_no_replace_raw(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from_c = CString::new(from.as_os_str().as_bytes())?;
    let to_c = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both pointers are valid NUL-terminated strings that outlive the call;
    // `renamex_np` does not retain them.
    let rc = unsafe { libc::renamex_np(from_c.as_ptr(), to_c.as_ptr(), libc::RENAME_EXCL) };
    if rc == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        // Filesystems without RENAME_EXCL support (exFAT, some network shares).
        Some(libc::ENOTSUP | libc::EINVAL) => checked_rename(from, to),
        _ => Err(error),
    }
}

/// Rename `from` to `to`, failing with `AlreadyExists` if `to` exists.
#[cfg(windows)]
#[allow(unsafe_code)]
fn rename_no_replace_raw(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |p: &Path| -> Vec<u16> {
        long_path(p)
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let (from_w, to_w) = (wide(from), wide(to));
    // An interior NUL would silently cut the path short.
    if [&from_w, &to_w]
        .iter()
        .any(|w| w[..w.len() - 1].contains(&0))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains a NUL character",
        ));
    }
    // SAFETY: both pointers are valid NUL-terminated UTF-16 strings that outlive the
    // call. Flags 0: no MOVEFILE_REPLACE_EXISTING (fail if the target exists) and no
    // MOVEFILE_COPY_ALLOWED (fail with ERROR_NOT_SAME_DEVICE across volumes).
    let ok = unsafe { MoveFileExW(from_w.as_ptr(), to_w.as_ptr(), 0) };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Rename `from` to `to`, failing with `AlreadyExists` if `to` exists: hard link, then
/// unlink (the link fails atomically when the target exists).
#[cfg(not(any(windows, target_os = "macos")))]
fn rename_no_replace_raw(from: &Path, to: &Path) -> io::Result<()> {
    match fs::hard_link(from, to) {
        Ok(()) => fs::remove_file(from).inspect_err(|_| {
            // Never leave both names behind: drop the link this call made.
            let _ = fs::remove_file(to);
        }),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::Unsupported | io::ErrorKind::PermissionDenied
            ) =>
        {
            // Filesystems without hard links.
            checked_rename(from, to)
        }
        Err(e) => Err(e),
    }
}

/// Last resort where the filesystem offers no atomic no-replace rename (exFAT, some
/// network shares): claim the name with an empty placeholder created exclusively
/// (`create_new` fails if anything is there), then rename over that placeholder. A file
/// another program creates at the target can no longer be replaced (review O5); if the
/// rename fails the placeholder is removed again.
#[cfg_attr(windows, allow(dead_code))]
fn checked_rename(from: &Path, to: &Path) -> io::Result<()> {
    File::options()
        .write(true)
        .create_new(true)
        .open(long_path(to))?;
    fs::rename(long_path(from), long_path(to)).inspect_err(|_| {
        if fs::metadata(long_path(to)).is_ok_and(|m| m.len() == 0) {
            let _ = fs::remove_file(long_path(to));
        }
    })
}

/// No-replace rename, retried while another process holds the file (Windows).
pub(crate) fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let mut waits = LOCK_RETRIES.iter();
    loop {
        match rename_no_replace_raw(from, to) {
            Err(e) if is_locked(&e) => match waits.next() {
                Some(wait) => thread::sleep(*wait),
                None => return Err(e),
            },
            other => return other,
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Test hook: treat every rename as crossing volumes, so the copy path runs.
    pub(crate) static FORCE_CROSS_DEVICE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn forced_cross_device() -> bool {
    #[cfg(test)]
    return FORCE_CROSS_DEVICE.with(std::cell::Cell::get);
    #[cfg(not(test))]
    false
}

/// A plain-language message for a failed move.
pub(crate) fn describe(error: &io::Error) -> String {
    if is_locked(error) {
        "the file is open in another program; close it and try again".into()
    } else if is_exists(error) {
        "a file already exists at the destination".into()
    } else if error.kind() == io::ErrorKind::NotFound {
        "the file or its folder no longer exists".into()
    } else if error.kind() == io::ErrorKind::PermissionDenied {
        "permission denied".into()
    } else {
        error.to_string()
    }
}

/// How [`rename_into`] went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Renamed {
    /// The file is at its target.
    Done,
    /// The target is on another volume: nothing happened; copy it instead
    /// ([`part_name`], [`copy_to_part`], [`publish_part`], then delete the source).
    CrossDevice,
}

/// Rename `from` to `to` without ever replacing an existing file, creating `to`'s
/// folders.
pub(crate) fn rename_into(from: &Path, to: &Path) -> Result<Renamed, String> {
    if let Some(parent) = to.parent() {
        create_dirs(parent).map_err(|e| describe(&e))?;
    }
    if forced_cross_device() {
        return Ok(Renamed::CrossDevice);
    }
    match rename_no_replace(from, to) {
        Ok(()) => {
            if let Some(parent) = to.parent() {
                sync_dir(parent);
            }
            Ok(Renamed::Done)
        }
        Err(e) if is_cross_device(&e) => Ok(Renamed::CrossDevice),
        Err(e) => Err(describe(&e)),
    }
}

/// `create_dir_all`, syncing the parent of every folder it creates (Unix).
pub(crate) fn create_dirs(dir: &Path) -> io::Result<()> {
    let mut missing = Vec::new();
    let mut current = Some(dir);
    while let Some(d) = current {
        if fs::symlink_metadata(long_path(d)).is_ok() {
            break;
        }
        missing.push(d);
        current = d.parent();
    }
    fs::create_dir_all(long_path(dir))?;
    for d in missing.iter().rev() {
        if let Some(parent) = d.parent() {
            sync_dir(parent);
        }
    }
    Ok(())
}

/// A fresh, unique file name for a partial copy (see [`PART_PREFIX`]).
pub(crate) fn part_name() -> String {
    let random = uuid::Uuid::new_v4().simple().to_string();
    format!("{PART_PREFIX}{}.tmp", &random[..12])
}

/// Copy `from` to the new file `part` (created exclusively, so an existing file is
/// never touched), sync it and verify it against `expected`. On failure, `part` is
/// removed only if this call created it (review O6).
pub(crate) fn copy_to_part(from: &Path, part: &Path, expected: ContentHash) -> Result<(), String> {
    let mut source = open_with_retry(from).map_err(|e| describe(&e))?;
    let modified = source.metadata().and_then(|m| m.modified()).ok();
    let mut target = File::options()
        .write(true)
        .create_new(true)
        .open(long_path(part))
        .map_err(|e| describe(&e))?;
    // All of what was read is compared with all of the copy: a large video's `expected`
    // is only a fingerprint of it (`hasher::hash_file`).
    let mut whole = blake3::Hasher::new();
    let result = (|| -> Result<(), String> {
        let mut buffer = vec![0u8; 1 << 20];
        loop {
            let n = match source.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(describe(&e)),
            };
            whole.update(&buffer[..n]);
            target.write_all(&buffer[..n]).map_err(|e| describe(&e))?;
        }
        if let Some(modified) = modified {
            let _ = target.set_modified(modified);
        }
        target.sync_all().map_err(|e| describe(&e))?;
        Ok(())
    })();
    drop(target);
    drop(source);
    let result = result.and_then(|()| {
        let part = long_path(part);
        let copied = hasher::hash_whole(&part).map_err(|e| describe(&e))?;
        let same = copied == whole.finalize().into()
            && (copied == expected
                || hasher::hash_file(&part).map_err(|e| describe(&e))?.hash == expected);
        if same {
            Ok(())
        } else {
            Err("the copy on the other drive did not verify; nothing was moved".into())
        }
    });
    if result.is_err() {
        let _ = fs::remove_file(long_path(part));
    }
    result
}

/// Rename the verified partial copy `part` (made by [`copy_to_part`]) to `to`, never
/// replacing a file. On failure the partial copy is removed.
pub(crate) fn publish_part(part: &Path, to: &Path) -> Result<(), String> {
    if let Err(e) = rename_no_replace(part, to) {
        let _ = fs::remove_file(long_path(part));
        return Err(describe(&e));
    }
    if let Some(parent) = to.parent() {
        sync_dir(parent);
    }
    Ok(())
}

/// Whether the path is longer than the platform accepts for a file (checked while
/// planning, so the failure is a plan error instead of a failed move; review O9).
pub(crate) fn path_too_long(abs: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        // `\\?\` paths: up to 32,767 UTF-16 units.
        long_path(abs).as_os_str().encode_wide().count() > 32_000
    }
    #[cfg(target_os = "macos")]
    {
        abs.as_os_str().len() >= 1024
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        abs.as_os_str().len() >= 4096
    }
}

fn open_with_retry(path: &Path) -> io::Result<File> {
    let mut waits = LOCK_RETRIES.iter();
    loop {
        match File::open(long_path(path)) {
            Err(e) if is_locked(&e) => match waits.next() {
                Some(wait) => thread::sleep(*wait),
                None => return Err(e),
            },
            other => return other,
        }
    }
}

pub(crate) fn remove_with_retry(path: &Path) -> io::Result<()> {
    let mut waits = LOCK_RETRIES.iter();
    loop {
        match fs::remove_file(long_path(path)) {
            Err(e) if is_locked(&e) => match waits.next() {
                Some(wait) => thread::sleep(*wait),
                None => return Err(e),
            },
            other => return other,
        }
    }
}

/// OS junk that does not keep a folder alive (deleted together with the folder).
pub(crate) fn is_junk_file(name: &str) -> bool {
    crate::scan::walk::is_junk(name)
}

/// The OS junk files in `dir`, or `None` if it holds anything else (or cannot be read).
fn only_junk(dir: &Path) -> Option<Vec<PathBuf>> {
    let mut junk = Vec::new();
    for entry in fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().is_ok_and(|t| t.is_file()) && is_junk_file(&name) {
            junk.push(entry.path());
        } else {
            return None;
        }
    }
    Some(junk)
}

/// Remove `dir` (relative to `root`) and then its parents while they hold nothing but
/// OS junk files. Never removes the root, anything under `.archivist/`, or a folder in
/// `keep` (the configured inbox, compared like [`crate::schema::path_key`]). Returns
/// the removed folders (relative).
pub(crate) fn remove_empty_dirs(roots: &Roots, dir: &str, keep: &[&str]) -> Vec<String> {
    let keep: Vec<String> = keep
        .iter()
        .map(|k| crate::schema::path_key(k.trim_matches('/')))
        .filter(|k| !k.is_empty())
        .collect();
    let mut removed = Vec::new();
    let mut current = dir.trim_matches('/').to_owned();
    // An additional folder itself stays, however empty (like the library folder).
    while !folders::inner(&current).is_empty() {
        if keep.contains(&crate::schema::path_key(&current)) {
            break;
        }
        let Ok(abs) = try_abs_path(roots, &current) else {
            break;
        };
        let abs = long_path(&abs);
        // An empty folder goes first without touching anything; junk files are only
        // deleted when nothing else is there, and the folder is checked again right
        // before it is removed.
        if fs::remove_dir(&abs).is_err() {
            let Some(junk) = only_junk(&abs) else {
                break;
            };
            if junk.is_empty() {
                break; // empty, yet it cannot be removed
            }
            for file in junk {
                let _ = fs::remove_file(file);
            }
            if only_junk(&abs).is_none_or(|j| !j.is_empty()) || fs::remove_dir(&abs).is_err() {
                break;
            }
        }
        removed.push(current.clone());
        current = match current.rfind('/') {
            Some(i) => current[..i].to_owned(),
            None => String::new(),
        };
    }
    if !removed.is_empty() {
        if let Ok(base) = roots.base(folders::split(dir).0) {
            sync_dir(base);
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash_of(bytes: &[u8]) -> ContentHash {
        blake3::hash(bytes).into()
    }

    #[test]
    fn rename_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.pdf");
        let b = dir.path().join("sub/b.pdf");
        fs::write(&a, b"one").unwrap();
        assert_eq!(rename_into(&a, &b), Ok(Renamed::Done));
        assert!(!a.exists());
        fs::write(&a, b"two").unwrap();
        let err = rename_into(&a, &b).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(fs::read(&b).unwrap(), b"one");
        assert_eq!(fs::read(&a).unwrap(), b"two");
    }

    #[test]
    fn copies_check_the_hash_and_never_replace() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.pdf");
        let b = dir.path().join("b.pdf");
        let part = dir.path().join(part_name());
        fs::write(&a, b"content").unwrap();
        let err = copy_to_part(&a, &part, hash_of(b"other")).unwrap_err();
        assert!(err.contains("did not verify"));
        assert!(a.exists() && !part.exists());
        copy_to_part(&a, &part, hash_of(b"content")).unwrap();
        publish_part(&part, &b).unwrap();
        assert!(!part.exists());
        assert_eq!(fs::read(&b).unwrap(), b"content");
        // Publishing over an existing file fails and drops only the partial copy.
        let part = dir.path().join(part_name());
        copy_to_part(&a, &part, hash_of(b"content")).unwrap();
        fs::write(&b, b"someone else").unwrap();
        assert!(publish_part(&part, &b).is_err());
        assert!(!part.exists());
        assert_eq!(fs::read(&b).unwrap(), b"someone else");
    }

    #[test]
    fn a_failed_copy_never_removes_a_file_it_did_not_create() {
        // Review O6: a file already at the partial name, or a source that cannot be
        // opened, must leave that file alone.
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.pdf");
        let part = dir.path().join(part_name());
        fs::write(&a, b"content").unwrap();
        fs::write(&part, b"not ours").unwrap();
        assert!(copy_to_part(&a, &part, hash_of(b"content")).is_err());
        assert_eq!(fs::read(&part).unwrap(), b"not ours");
        let missing = dir.path().join("missing.pdf");
        assert!(copy_to_part(&missing, &part, hash_of(b"content")).is_err());
        assert_eq!(fs::read(&part).unwrap(), b"not ours");
        // Part names are unique per call.
        assert_ne!(part_name(), part_name());
        assert!(crate::filing::is_temp_name(&part_name()));
    }

    #[test]
    fn checked_rename_claims_the_name_first() {
        // Review O5: the fallback never replaces a file at the target.
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.pdf");
        let b = dir.path().join("b.pdf");
        fs::write(&a, b"mine").unwrap();
        fs::write(&b, b"theirs").unwrap();
        let err = checked_rename(&a, &b).unwrap_err();
        assert!(is_exists(&err), "{err}");
        assert_eq!(fs::read(&b).unwrap(), b"theirs");
        fs::remove_file(&b).unwrap();
        checked_rename(&a, &b).unwrap();
        assert!(!a.exists());
        assert_eq!(fs::read(&b).unwrap(), b"mine");
        // A failed rename leaves no placeholder behind.
        let c = dir.path().join("c.pdf");
        assert!(checked_rename(&dir.path().join("gone.pdf"), &c).is_err());
        assert!(!c.exists());
    }

    #[test]
    fn unsafe_relative_paths_are_refused() {
        // Review O2.
        let root = Path::new("lib");
        for good in [
            "a.pdf",
            "a/b c/d.pdf",
            "x/.archivist-abc-1.tmp",
            "Mörk/ü.pdf",
        ] {
            assert!(is_safe_rel(good), "{good}");
            assert_eq!(
                abs_path(&Roots::single(root), good),
                try_abs_path(&Roots::single(root), good).unwrap()
            );
        }
        // The root itself is a folder, never a file path.
        assert!(!is_safe_rel(""));
        assert_eq!(
            try_abs_path(&Roots::single(root), "").unwrap(),
            std::path::absolute(root).unwrap()
        );
        let mut bad = vec![
            "..",
            "../x",
            "a/../../x",
            "a/./b",
            "a//b",
            "/etc/passwd",
            ".archivist/catalog.db",
            "a/.ARCHIVIST/x",
            "a\0b",
        ];
        if cfg!(windows) {
            bad.extend([
                "C:/x",
                "C:x",
                r"a\..\..\x",
                r"\\srv\share\x",
                "a.pdf:stream",
            ]);
        }
        for rel in bad {
            assert!(!is_safe_rel(rel), "{rel:?}");
            assert!(try_abs_path(&Roots::single(root), rel).is_err(), "{rel:?}");
            assert!(
                fs::metadata(abs_path(&Roots::single(root), rel)).is_err(),
                "{rel:?}"
            );
        }
    }

    #[test]
    fn empty_dirs_are_removed_up_to_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("a/b/c")).unwrap();
        fs::write(root.join("a/b/c/.DS_Store"), b"x").unwrap();
        fs::write(root.join("a/b/Thumbs.db"), b"x").unwrap();
        fs::write(root.join("a/keep.pdf"), b"x").unwrap();
        assert_eq!(
            remove_empty_dirs(&Roots::single(root), "a/b/c", &[]),
            ["a/b/c", "a/b"]
        );
        assert!(root.join("a/keep.pdf").exists());
        fs::create_dir_all(root.join(".archivist/journal")).unwrap();
        assert!(remove_empty_dirs(&Roots::single(root), ".archivist/journal", &[]).is_empty());
        fs::create_dir_all(root.join("x")).unwrap();
        assert_eq!(remove_empty_dirs(&Roots::single(root), "x", &[]), ["x"]);
        assert!(root.exists());
        // The inbox stays, even when emptied (review O9).
        fs::create_dir_all(root.join("_Inbox/sub")).unwrap();
        assert_eq!(
            remove_empty_dirs(&Roots::single(root), "_Inbox/sub", &["_inbox/"]),
            ["_Inbox/sub"]
        );
        assert!(root.join("_Inbox").is_dir());
        // A folder with a leftover partial copy is kept.
        fs::create_dir_all(root.join("p")).unwrap();
        fs::write(root.join("p").join(part_name()), b"x").unwrap();
        assert!(remove_empty_dirs(&Roots::single(root), "p", &[]).is_empty());
    }

    #[test]
    fn lock_violations_are_retried() {
        // Review O10: a file held open without sharing (Windows) is moved once it is
        // released within the retry window.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let dir = tempfile::tempdir().unwrap();
            let a = dir.path().join("a.pdf");
            let b = dir.path().join("b.pdf");
            fs::write(&a, b"held").unwrap();
            let held = File::options().read(true).share_mode(0).open(&a).unwrap();
            let releaser = thread::spawn(move || {
                thread::sleep(Duration::from_millis(150));
                drop(held);
            });
            assert_eq!(rename_into(&a, &b), Ok(Renamed::Done));
            releaser.join().unwrap();
            assert_eq!(fs::read(&b).unwrap(), b"held");
            // Held for longer than all retries: a plain message, nothing moved.
            let held = File::options().read(true).share_mode(0).open(&b).unwrap();
            let err = rename_into(&b, &a).unwrap_err();
            assert!(err.contains("open in another program"), "{err}");
            drop(held);
            assert!(b.exists() && !a.exists());
        }
    }

    #[test]
    fn long_paths_get_the_verbatim_prefix_on_windows() {
        if cfg!(windows) {
            assert_eq!(
                long_path(Path::new(r"C:\a/b")),
                PathBuf::from(r"\\?\C:\a\b")
            );
            assert_eq!(
                long_path(Path::new(r"\\srv\share\x")),
                PathBuf::from(r"\\?\UNC\srv\share\x")
            );
            assert_eq!(long_path(Path::new("rel")), PathBuf::from("rel"));
            // A path longer than MAX_PATH works end to end.
            let dir = tempfile::tempdir().unwrap();
            let deep = (0..12).fold(dir.path().to_path_buf(), |p, i| {
                p.join(format!("{i:02}-{}", "x".repeat(20)))
            });
            let from = dir.path().join("a.pdf");
            fs::write(&from, b"deep").unwrap();
            let to = deep.join("a.pdf");
            assert!(to.as_os_str().len() > 260);
            rename_into(&from, &to).unwrap();
            assert!(fs::metadata(long_path(&to)).is_ok());
        }
    }
}
