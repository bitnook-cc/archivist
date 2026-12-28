//! Deleting a library (design §3, "Deleting a library"): Archivist forgets the library,
//! the user's files stay exactly where they are.
//!
//! [`Library::delete`] consumes the open library (so it holds the lock and nothing else
//! can use it), refuses while another computer has it open or an Organize run is
//! interrupted, then deletes, in this order:
//!
//! 1. the library's search index on this computer (`index::manage::delete_for`, which
//!    takes the index lock: [`Error::IndexBusy`] refuses before anything else is gone),
//!    its `indexing.json` entry and this computer's tag-provider approvals for it;
//! 2. closes the library (catalog connection, machine stamp, lock);
//! 3. renames `.archivist/` to a unique `.archivist-deleting-<random>` sibling, so the
//!    folder stops being a library at once ([`Error::DeleteFailed`] when that is
//!    impossible: nothing of the library is lost then except the disposable index);
//! 4. removes the library from the recent list;
//! 5. removes the renamed folder, best effort: what a sync client or another program
//!    holds stays and is reported ([`DeleteReport::leftover`]), the library counts as
//!    deleted all the same.
//!
//! Removal never follows a symbolic link or junction out of `.archivist/`: a link is
//! removed itself, never what it points to. Nothing outside `.archivist/` is touched.

use crate::{
    index::{manage, store},
    library::{journal_blocker, META_DIR},
    providers::{root_key, Approvals},
    stamp, Error, Library, Result,
};
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

/// Prefix of the name `.archivist/` is renamed to while it is removed.
pub const DELETING_PREFIX: &str = ".archivist-deleting-";

/// What [`Library::delete`] did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeleteReport {
    /// The library folder (still there, with every file of the user).
    pub root: PathBuf,
    /// The library's name.
    pub name: String,
    /// Bytes of the search index deleted on this computer (0 without one).
    pub index_bytes: u64,
    /// Bytes of `.archivist/` freed (links counted as themselves).
    pub meta_bytes: u64,
    /// The renamed `.archivist/` when part of it could not be removed (a program held a
    /// file): no longer a library, safe to delete by hand.
    pub leftover: Option<PathBuf>,
}

impl Library {
    /// Whether this library may be deleted now ([`Library::delete`] checks it too): not
    /// while another computer has it open ([`Error::DeleteOpenElsewhere`], or
    /// [`Error::TakenOver`] once this session lost it), not while an Organize run is
    /// interrupted or a journal cannot be read ([`Error::DeleteOrganizePending`]).
    pub fn check_delete(&self) -> Result<()> {
        let meta = self.meta_dir();
        if let Some(found) = stamp::read(&meta).filter(|s| !s.is_this_machine()) {
            if found.is_fresh(crate::journal::unix_now()) {
                return Err(Error::DeleteOpenElsewhere {
                    host: found.host,
                    since: found.heartbeat,
                });
            }
        }
        self.ensure_owner()?;
        if let Some(blocker) = journal_blocker(&meta) {
            let detail = match blocker {
                crate::journal::Blocker::Pending(id) => format!("plan {id}"),
                crate::journal::Blocker::Unreadable(message) => message,
            };
            return Err(Error::DeleteOrganizePending { detail });
        }
        Ok(())
    }

    /// Delete this library: its search index on this computer and its `.archivist/`
    /// folder (catalog, tags and places, reading progress, Organize history, backups,
    /// covers). The user's files and folders are never touched. See the module docs
    /// for the order and the refusals.
    pub fn delete(self) -> Result<DeleteReport> {
        self.check_delete()?;
        let root = self.root().to_owned();
        let id = self.config().id.clone();
        let name = self.config().name.clone();
        let meta = self.meta_dir();

        // 1. What this computer keeps about the library outside it. The index first:
        // while another process writes it, nothing is deleted at all.
        let index_bytes = manage::delete_for(&id, &root)?;
        if let Err(e) = store::remove_switch(&id, &root) {
            tracing::warn!(%e, "could not forget the indexing switch");
        }
        match Approvals::system().and_then(|a| a.forget_library(&id, &root_key(&root))) {
            Ok(_) => {}
            Err(e) => tracing::warn!(%e, "could not forget the provider approvals"),
        }

        // 2. Close: catalog connection, stamp and lock go (a renamed folder with open
        // files in it is refused on Windows).
        let meta_bytes = tree_bytes(&meta);
        drop(self);

        // 3. Stop being a library, in one step.
        let doomed = move_aside(&root, &meta)?;

        // 4. The recent list (under the name the library was opened with, and resolved).
        crate::recent::remove(&root);
        if let Ok(resolved) = fs::canonicalize(&root) {
            crate::recent::remove(Path::new(&store::normalize_root(&resolved)));
        }

        // 5. The renamed folder, as far as possible.
        let leftover = match remove_tree(&doomed) {
            Ok(()) => None,
            Err(e) => {
                tracing::warn!(%e, path = %doomed.display(), "could not remove all of the old library folder");
                Some(doomed)
            }
        };
        Ok(DeleteReport {
            root,
            name,
            index_bytes,
            meta_bytes,
            leftover,
        })
    }
}

/// Rename `meta` to a unique `.archivist-deleting-<random>` beside it. Retried for a
/// moment: a reader that is just closing, or a virus scanner, may hold a file briefly.
fn move_aside(root: &Path, meta: &Path) -> Result<PathBuf> {
    const ATTEMPTS: u32 = 20;
    const PAUSE: Duration = Duration::from_millis(100);
    let mut last = None;
    for _ in 0..ATTEMPTS {
        let random = uuid::Uuid::new_v4().simple().to_string();
        let target = root.join(format!("{DELETING_PREFIX}{}", &random[..12]));
        if fs::symlink_metadata(&target).is_ok() {
            continue;
        }
        match fs::rename(meta, &target) {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::NotLibrary(root.to_owned()))
            }
            Err(e) => {
                last = Some(e);
                std::thread::sleep(PAUSE);
            }
        }
    }
    Err(Error::DeleteFailed {
        path: root.join(META_DIR),
        detail: last.map_or_else(|| "no free name".to_owned(), |e| e.to_string()),
    })
}

/// Whether `meta` describes a link (symbolic link, or on Windows any reparse point such
/// as a junction): removed itself, never followed.
#[cfg(windows)]
pub(crate) fn is_link(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_type().is_symlink() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
pub(crate) fn is_link(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// Whether a link is a Windows directory link (symlink or junction), removed with
/// `remove_dir`.
fn link_to_folder(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

/// Bytes under `path`, without following links.
fn tree_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if is_link(&meta) || !meta.is_dir() {
        return meta.len();
    }
    fs::read_dir(path)
        .map(|entries| entries.flatten().map(|e| tree_bytes(&e.path())).sum())
        .unwrap_or(0)
}

/// Remove `path` and everything under it, never following a link: a link (to a file or
/// a folder, a junction) is removed itself. Goes on past failures and returns the first
/// one, so as much as possible is gone.
fn remove_tree(path: &Path) -> std::io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if is_link(&meta) {
        return remove_link(path, &meta);
    }
    if !meta.is_dir() {
        return remove_file(path, &meta);
    }
    let mut first = None;
    match fs::read_dir(path) {
        Ok(entries) => {
            for entry in entries {
                let result = entry.and_then(|e| remove_tree(&e.path()));
                if let Err(e) = result {
                    first.get_or_insert(e);
                }
            }
        }
        Err(e) => {
            first.get_or_insert(e);
        }
    }
    if let Err(e) = fs::remove_dir(path) {
        if e.kind() != std::io::ErrorKind::NotFound {
            first.get_or_insert(e);
        }
    }
    first.map_or(Ok(()), Err)
}

/// Remove a link itself. A link to a folder (Windows directory symlink or junction) is
/// removed with `remove_dir`, which never deletes the target's contents.
fn remove_link(path: &Path, meta: &fs::Metadata) -> std::io::Result<()> {
    let removed = if link_to_folder(meta) {
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    };
    match removed {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        // The other kind of link (a file symlink that looks like a folder, or the
        // reverse): try the other call, still on the link only.
        Err(first) => match fs::remove_file(path).or_else(|_| fs::remove_dir(path)) {
            Ok(()) => Ok(()),
            Err(_) => Err(first),
        },
    }
}

/// Remove a file, clearing a read-only flag first if needed (Windows refuses those).
fn remove_file(path: &Path, meta: &fs::Metadata) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) if meta.permissions().readonly() => {
            let mut permissions = meta.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            if fs::set_permissions(path, permissions).is_err() {
                return Err(e);
            }
            fs::remove_file(path)
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_tree_removes_nested_folders_and_read_only_files() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("top");
        fs::create_dir_all(top.join("a/b")).unwrap();
        fs::write(top.join("a/b/f.txt"), b"x").unwrap();
        let ro = top.join("a/ro.txt");
        fs::write(&ro, b"y").unwrap();
        let mut p = fs::metadata(&ro).unwrap().permissions();
        p.set_readonly(true);
        fs::set_permissions(&ro, p).unwrap();
        assert_eq!(tree_bytes(&top), 2);
        remove_tree(&top).unwrap();
        assert!(!top.exists());
        assert!(dir.path().exists());
    }
}
