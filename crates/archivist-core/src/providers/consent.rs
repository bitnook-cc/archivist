//! Per-machine approval of tag providers (review D1).
//!
//! A library describes its providers in `library.toml`, but that file travels with the
//! library folder (shared, synced, downloaded). So a provider only runs after *this
//! machine* approved it. Approvals live outside every library, as
//! `provider-approvals.json` in the per-user settings folder ([`crate::home`], next to
//! the machine id), keyed by library id, provider id, the library's folder on this
//! machine ([`root_key`]) and the hash of that provider's config table
//! ([`super::ProviderInfo::config_hash`]). A changed config no longer matches its
//! approval and must be approved again; so does a copy of the library in another folder
//! (same id, same config), which would otherwise inherit the approval (review P9).
//!
//! "Run automatically after a scan" is part of this machine's consent too (review P8):
//! `[providers] auto = true` in `library.toml` is only an intent, honoured when this
//! machine also turned it on for that library ([`Approvals::set_auto`]).

use crate::{library::write_atomic, Error, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// File name of the approval store inside the settings folder.
pub const APPROVALS_FILE: &str = "provider-approvals.json";

/// One approval: this machine may run `provider` of `library` (in the folder `root`)
/// while its config hash is `config_hash`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub library: String,
    pub provider: String,
    pub config_hash: String,
    /// The library folder on this machine ([`root_key`]). Approvals written before it
    /// existed have none and match no folder (they show as changed).
    #[serde(default)]
    pub root: String,
    /// Unix seconds.
    pub approved: i64,
    /// What the user was shown when approving (for display).
    #[serde(default)]
    pub summary: String,
}

/// This machine runs the approved providers of `library` (in `root`) after each scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AutoRun {
    library: String,
    root: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ApprovalFile {
    #[serde(default)]
    approvals: Vec<Approval>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    auto: Vec<AutoRun>,
}

/// The library folder `root` as approvals record it: canonical where possible, and
/// case-folded on Windows (where paths are case-insensitive).
pub fn root_key(root: &Path) -> String {
    let path = fs::canonicalize(root)
        .or_else(|_| std::path::absolute(root))
        .unwrap_or_else(|_| root.to_owned());
    let text = path.to_string_lossy().into_owned();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// The approval store: a JSON file outside the library.
#[derive(Debug)]
pub struct Approvals {
    path: PathBuf,
    /// Serializes read-modify-write within this process.
    write: Mutex<()>,
}

impl Approvals {
    /// The store of this user account (`provider-approvals.json` in [`crate::home::dir`]).
    pub fn system() -> Result<Approvals> {
        let dir = crate::home::dir().ok_or_else(|| {
            Error::Provider("no settings folder to keep provider approvals in".into())
        })?;
        Ok(Approvals::at(dir.join(APPROVALS_FILE)))
    }

    /// A store in the file `path` (tests, or an app that keeps its own settings dir).
    pub fn at(path: impl Into<PathBuf>) -> Approvals {
        Approvals {
            path: path.into(),
            write: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn load(&self) -> Result<ApprovalFile> {
        match fs::read_to_string(&self.path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| {
                Error::Provider(format!(
                    "cannot read provider approvals {}: {e}",
                    self.path.display()
                ))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ApprovalFile::default()),
            Err(e) => Err(e.into()),
        }
    }

    fn save(&self, file: &ApprovalFile) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_vec_pretty(file).expect("approvals serialize");
        write_atomic(&self.path, &text)
    }

    /// The approval of `provider` in `library` at `root` (a [`root_key`]), whatever its
    /// config hash.
    pub fn get(&self, library: &str, provider: &str, root: &str) -> Result<Option<Approval>> {
        Ok(self
            .load()?
            .approvals
            .into_iter()
            .find(|a| a.library == library && a.provider == provider && a.root == root))
    }

    /// Whether `provider` of `library` was approved on this machine at all (any folder,
    /// any config): a mismatch then shows as "changed".
    pub fn any(&self, library: &str, provider: &str) -> Result<bool> {
        Ok(self
            .load()?
            .approvals
            .iter()
            .any(|a| a.library == library && a.provider == provider))
    }

    /// Whether `provider` of `library` at `root` is approved with exactly `config_hash`.
    pub fn is_approved(
        &self,
        library: &str,
        provider: &str,
        root: &str,
        config_hash: &str,
    ) -> Result<bool> {
        Ok(self
            .get(library, provider, root)?
            .is_some_and(|a| a.config_hash == config_hash))
    }

    /// Approve (replacing an approval of an older config in the same folder).
    pub fn approve(&self, approval: Approval) -> Result<()> {
        let _guard = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.load()?;
        file.approvals.retain(|a| {
            !(a.library == approval.library
                && a.provider == approval.provider
                && (a.root == approval.root || a.root.is_empty()))
        });
        file.approvals.push(approval);
        self.save(&file)
    }

    /// Withdraw the approval (in every folder); returns whether there was one.
    pub fn revoke(&self, library: &str, provider: &str) -> Result<bool> {
        let _guard = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.load()?;
        let before = file.approvals.len();
        file.approvals
            .retain(|a| !(a.library == library && a.provider == provider));
        if file.approvals.len() == before {
            return Ok(false);
        }
        self.save(&file)?;
        Ok(true)
    }

    /// Forget everything this machine allowed for `library` at `root` (a [`root_key`]):
    /// its approvals and "run after a scan" (the library was deleted). Returns whether
    /// anything was there.
    pub fn forget_library(&self, library: &str, root: &str) -> Result<bool> {
        let _guard = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.load()?;
        let before = (file.approvals.len(), file.auto.len());
        file.approvals
            .retain(|a| !(a.library == library && a.root == root));
        file.auto
            .retain(|a| !(a.library == library && a.root == root));
        if (file.approvals.len(), file.auto.len()) == before {
            return Ok(false);
        }
        self.save(&file)?;
        Ok(true)
    }

    /// Whether this machine runs the approved providers of `library` at `root` after a
    /// scan.
    pub fn auto(&self, library: &str, root: &str) -> Result<bool> {
        Ok(self
            .load()?
            .auto
            .iter()
            .any(|a| a.library == library && a.root == root))
    }

    /// Turn running after a scan on or off for `library` at `root` on this machine.
    pub fn set_auto(&self, library: &str, root: &str, on: bool) -> Result<()> {
        let _guard = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.load()?;
        let before = file.auto.len();
        file.auto
            .retain(|a| !(a.library == library && a.root == root));
        if on {
            file.auto.push(AutoRun {
                library: library.to_owned(),
                root: root.to_owned(),
            });
        } else if file.auto.len() == before {
            return Ok(());
        }
        self.save(&file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approval(library: &str, provider: &str, root: &str, hash: &str) -> Approval {
        Approval {
            library: library.into(),
            provider: provider.into(),
            config_hash: hash.into(),
            root: root.into(),
            approved: 1,
            summary: String::new(),
        }
    }

    #[test]
    fn approvals_are_keyed_by_library_provider_root_and_hash() {
        let dir = tempfile::tempdir().unwrap();
        let store = Approvals::at(dir.path().join("sub").join(APPROVALS_FILE));
        assert!(!store.is_approved("lib", "p", "/a", "h1").unwrap());
        store.approve(approval("lib", "p", "/a", "h1")).unwrap();
        assert!(store.is_approved("lib", "p", "/a", "h1").unwrap());
        assert!(!store.is_approved("lib", "p", "/a", "h2").unwrap());
        assert!(!store.is_approved("other", "p", "/a", "h1").unwrap());
        assert!(!store.is_approved("lib", "q", "/a", "h1").unwrap());
        // A copy of the library in another folder does not inherit it (review P9).
        assert!(!store.is_approved("lib", "p", "/copy", "h1").unwrap());
        assert!(store.any("lib", "p").unwrap());
        assert!(store.revoke("lib", "p").unwrap());
        assert!(!store.revoke("lib", "p").unwrap());
        assert!(!store.is_approved("lib", "p", "/a", "h1").unwrap());
    }

    #[test]
    fn approvals_without_a_folder_match_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(APPROVALS_FILE);
        fs::write(
            &path,
            r#"{"approvals":[{"library":"lib","provider":"p","config_hash":"h","approved":1}]}"#,
        )
        .unwrap();
        let store = Approvals::at(&path);
        assert!(!store.is_approved("lib", "p", "/a", "h").unwrap());
        assert!(store.any("lib", "p").unwrap());
        // Approving again replaces the old one.
        store.approve(approval("lib", "p", "/a", "h")).unwrap();
        assert_eq!(store.load().unwrap().approvals.len(), 1);
    }

    #[test]
    fn auto_is_per_machine_and_folder() {
        let dir = tempfile::tempdir().unwrap();
        let store = Approvals::at(dir.path().join(APPROVALS_FILE));
        assert!(!store.auto("lib", "/a").unwrap());
        store.set_auto("lib", "/a", true).unwrap();
        store.set_auto("lib", "/a", true).unwrap();
        assert!(store.auto("lib", "/a").unwrap());
        assert!(!store.auto("lib", "/copy").unwrap());
        store.set_auto("lib", "/a", false).unwrap();
        assert!(!store.auto("lib", "/a").unwrap());
    }
}
