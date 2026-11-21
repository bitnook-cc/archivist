//! Per-machine approval of tag providers (review D1).
//!
//! A library describes its providers in `library.toml`, but that file travels with the
//! library folder (shared, synced, downloaded). So a provider only runs after *this
//! machine* approved it. Approvals live outside every library, in
//! `<user data dir>/archivist/provider-approvals.json` (next to the machine id, see
//! [`crate::stamp::user_data_dir`]), keyed by library id, provider id and the hash of
//! that provider's config table ([`super::ProviderInfo::config_hash`]). A changed
//! config no longer matches its approval and must be approved again.

use crate::{library::write_atomic, Error, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// File name of the approval store inside the user data dir.
pub const APPROVALS_FILE: &str = "provider-approvals.json";

/// One approval: this machine may run `provider` of `library` while its config hash is
/// `config_hash`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub library: String,
    pub provider: String,
    pub config_hash: String,
    /// Unix seconds.
    pub approved: i64,
    /// What the user was shown when approving (for display).
    #[serde(default)]
    pub summary: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ApprovalFile {
    #[serde(default)]
    approvals: Vec<Approval>,
}

/// The approval store: a JSON file outside the library.
#[derive(Debug)]
pub struct Approvals {
    path: PathBuf,
    /// Serializes read-modify-write within this process.
    write: Mutex<()>,
}

impl Approvals {
    /// The store of this user account (`<data dir>/archivist/provider-approvals.json`).
    pub fn system() -> Result<Approvals> {
        let dir = crate::stamp::user_data_dir().ok_or_else(|| {
            Error::Provider("no user data directory to keep provider approvals in".into())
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

    /// The approval of `provider` in `library`, whatever its config hash.
    pub fn get(&self, library: &str, provider: &str) -> Result<Option<Approval>> {
        Ok(self
            .load()?
            .approvals
            .into_iter()
            .find(|a| a.library == library && a.provider == provider))
    }

    /// Whether `provider` of `library` is approved with exactly `config_hash`.
    pub fn is_approved(&self, library: &str, provider: &str, config_hash: &str) -> Result<bool> {
        Ok(self
            .get(library, provider)?
            .is_some_and(|a| a.config_hash == config_hash))
    }

    /// Approve (replacing an approval of an older config).
    pub fn approve(&self, approval: Approval) -> Result<()> {
        let _guard = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.load()?;
        file.approvals
            .retain(|a| !(a.library == approval.library && a.provider == approval.provider));
        file.approvals.push(approval);
        self.save(&file)
    }

    /// Withdraw the approval; returns whether there was one.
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approvals_are_keyed_by_library_provider_and_hash() {
        let dir = tempfile::tempdir().unwrap();
        let store = Approvals::at(dir.path().join("sub").join(APPROVALS_FILE));
        assert!(!store.is_approved("lib", "p", "h1").unwrap());
        store
            .approve(Approval {
                library: "lib".into(),
                provider: "p".into(),
                config_hash: "h1".into(),
                approved: 1,
                summary: String::new(),
            })
            .unwrap();
        assert!(store.is_approved("lib", "p", "h1").unwrap());
        assert!(!store.is_approved("lib", "p", "h2").unwrap());
        assert!(!store.is_approved("other", "p", "h1").unwrap());
        assert!(!store.is_approved("lib", "q", "h1").unwrap());
        assert!(store.revoke("lib", "p").unwrap());
        assert!(!store.revoke("lib", "p").unwrap());
        assert!(!store.is_approved("lib", "p", "h1").unwrap());
    }
}
