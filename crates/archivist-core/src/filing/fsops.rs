//! File operations for filing (design §8): no-replace renames, verified cross-device
//! moves, retries for locked files, long Windows paths and empty-folder cleanup.
//!
//! No-replace renames need the platform APIs: `renamex_np(RENAME_EXCL)` on macOS,
//! `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING` on Windows, and `link` + `unlink`
//! elsewhere. These are the only `unsafe` blocks in the workspace.

use crate::{hash::ContentHash, scan::hasher, META_DIR};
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

/// Suffix of a partial copy during a cross-device move.
const PART_SUFFIX: &str = ".archivist-part";

/// Absolute path of the catalog path `rel` (`/`-separated) under `root`.
pub(crate) fn abs_path(root: &Path, rel: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        path.push(part);
    }
    path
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
        Ok(()) => fs::remove_file(from),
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

/// Last resort where the filesystem offers no atomic no-replace rename: check, then
/// rename. Racy only against other programs writing the same path at the same moment.
#[cfg_attr(windows, allow(dead_code))]
fn checked_rename(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the target already exists",
        ));
    }
    fs::rename(from, to)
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

/// How a file was moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Moved {
    Renamed,
    /// Copied to another volume, verified, then the source deleted.
    Copied,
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

/// Move the file `from` to `to` without ever replacing an existing file, creating
/// `to`'s folders. Across volumes the file is copied, synced, verified against
/// `expected` and only then is the source deleted.
pub(crate) fn move_file(from: &Path, to: &Path, expected: ContentHash) -> Result<Moved, String> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(long_path(parent)).map_err(|e| describe(&e))?;
    }
    match rename_no_replace(from, to) {
        Ok(()) => {
            if let Some(parent) = to.parent() {
                sync_dir(parent);
            }
            Ok(Moved::Renamed)
        }
        Err(e) if is_cross_device(&e) => copy_verified(from, to, expected).map(|()| Moved::Copied),
        Err(e) => Err(describe(&e)),
    }
}

/// Cross-volume move: copy to a partial file, sync, verify, rename into place, delete
/// the source.
fn copy_verified(from: &Path, to: &Path, expected: ContentHash) -> Result<(), String> {
    let mut part_name = to.file_name().unwrap_or_default().to_owned();
    part_name.push(PART_SUFFIX);
    let part = to.with_file_name(part_name);
    let result = (|| -> Result<(), String> {
        let mut source = open_with_retry(from).map_err(|e| describe(&e))?;
        let modified = source.metadata().and_then(|m| m.modified()).ok();
        let mut target = File::options()
            .write(true)
            .create_new(true)
            .open(long_path(&part))
            .map_err(|e| describe(&e))?;
        let mut buffer = vec![0u8; 1 << 20];
        loop {
            let n = match source.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(describe(&e)),
            };
            target.write_all(&buffer[..n]).map_err(|e| describe(&e))?;
        }
        if let Some(modified) = modified {
            let _ = target.set_modified(modified);
        }
        target.sync_all().map_err(|e| describe(&e))?;
        drop(target);
        drop(source);
        let copied = hasher::hash_file(&long_path(&part)).map_err(|e| describe(&e))?;
        if copied.hash != expected {
            return Err("the copy on the other drive did not verify; nothing was moved".into());
        }
        rename_no_replace(&part, to).map_err(|e| describe(&e))?;
        if let Some(parent) = to.parent() {
            sync_dir(parent);
        }
        Ok(())
    })();
    if let Err(message) = result {
        let _ = fs::remove_file(long_path(&part));
        return Err(message);
    }
    remove_with_retry(from).map_err(|e| {
        format!(
            "copied, but the original could not be deleted ({})",
            describe(&e)
        )
    })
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

/// Remove `dir` (relative to `root`) and then its parents while they hold nothing but
/// OS junk files. Never removes the root or anything under `.archivist/`. Returns the
/// removed folders (relative).
pub(crate) fn remove_empty_dirs(root: &Path, dir: &str) -> Vec<String> {
    let mut removed = Vec::new();
    let mut current = dir.trim_matches('/').to_owned();
    while !current.is_empty() {
        let first = current.split('/').next().unwrap_or_default();
        if first == META_DIR {
            break;
        }
        let abs = long_path(&abs_path(root, &current));
        let Ok(entries) = fs::read_dir(&abs) else {
            break;
        };
        let mut junk = Vec::new();
        let mut keep = false;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_file = entry.file_type().is_ok_and(|t| t.is_file());
            if is_file && is_junk_file(&name) {
                junk.push(entry.path());
            } else {
                keep = true;
                break;
            }
        }
        if keep {
            break;
        }
        for file in junk {
            let _ = fs::remove_file(file);
        }
        if fs::remove_dir(&abs).is_err() {
            break;
        }
        removed.push(current.clone());
        current = match current.rfind('/') {
            Some(i) => current[..i].to_owned(),
            None => String::new(),
        };
    }
    if !removed.is_empty() {
        sync_dir(root);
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
        assert_eq!(move_file(&a, &b, hash_of(b"one")), Ok(Moved::Renamed));
        assert!(!a.exists());
        fs::write(&a, b"two").unwrap();
        let err = move_file(&a, &b, hash_of(b"two")).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(fs::read(&b).unwrap(), b"one");
        assert_eq!(fs::read(&a).unwrap(), b"two");
    }

    #[test]
    fn copy_verified_checks_the_hash() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.pdf");
        let b = dir.path().join("b.pdf");
        fs::write(&a, b"content").unwrap();
        let err = copy_verified(&a, &b, hash_of(b"other")).unwrap_err();
        assert!(err.contains("did not verify"));
        assert!(a.exists() && !b.exists());
        assert!(!dir.path().join("b.pdf.archivist-part").exists());
        copy_verified(&a, &b, hash_of(b"content")).unwrap();
        assert!(!a.exists());
        assert_eq!(fs::read(&b).unwrap(), b"content");
    }

    #[test]
    fn empty_dirs_are_removed_up_to_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("a/b/c")).unwrap();
        fs::write(root.join("a/b/c/.DS_Store"), b"x").unwrap();
        fs::write(root.join("a/b/Thumbs.db"), b"x").unwrap();
        fs::write(root.join("a/keep.pdf"), b"x").unwrap();
        assert_eq!(remove_empty_dirs(root, "a/b/c"), ["a/b/c", "a/b"]);
        assert!(root.join("a/keep.pdf").exists());
        fs::create_dir_all(root.join(".archivist/journal")).unwrap();
        assert!(remove_empty_dirs(root, ".archivist/journal").is_empty());
        fs::create_dir_all(root.join("x")).unwrap();
        assert_eq!(remove_empty_dirs(root, "x"), ["x"]);
        assert!(root.exists());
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
            move_file(&from, &to, hash_of(b"deep")).unwrap();
            assert!(fs::metadata(long_path(&to)).is_ok());
        }
    }
}
