//! Recently opened libraries: a thin wrapper over `archivist_core::recent`, which keeps
//! the list in the per-user settings folder shared with the CLI.

pub use archivist_core::recent::same_root;
use archivist_core::recent::RecentList;
pub use archivist_core::RecentLibrary;
use std::path::Path;

/// The recent list the app uses (this user's, or a test folder's).
pub struct RecentStore(RecentList);

impl RecentStore {
    /// This user's list (`recent.json` in the settings folder).
    pub fn user() -> Self {
        RecentStore(RecentList::user())
    }

    /// The list kept in `dir` (tests).
    pub fn in_dir(dir: &Path) -> Self {
        RecentStore(RecentList::in_dir(dir))
    }

    /// Newest first; unreachable libraries are kept with `available: false`.
    pub fn list(&self) -> Vec<RecentLibrary> {
        self.0.list()
    }

    pub fn contains(&self, root: &Path) -> bool {
        self.0.contains(root)
    }

    pub fn remove(&self, root: &Path) {
        self.0.remove(root);
    }

    pub fn touch(&self, root: &Path, name: &str, kind: &str, item_count: Option<u64>) {
        self.0.touch(root, name, kind, item_count);
    }

    pub fn update(&self, root: &Path, name: Option<&str>, item_count: Option<u64>) {
        self.0.update(root, name, item_count);
    }
}

/// `YYYY-MM-DDTHH:MM:SSZ` for Unix seconds.
pub fn iso_from_unix(secs: u64) -> String {
    archivist_core::iso_utc(i64::try_from(secs).unwrap_or(i64::MAX))
}
