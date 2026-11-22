//! The per-user settings folder (design §3, "Per-user settings").
//!
//! Everything Archivist keeps about this user account rather than about a library lives
//! in one folder owned by the core, shared by the app and the CLI:
//!
//! - `machine-id`: this installation's stable id ([`crate::stamp::machine_id`]), kept in
//!   the local, non-roaming folder ([`local_dir`]),
//! - `provider-approvals.json`: which tag providers this computer allowed
//!   ([`crate::providers::Approvals`]),
//! - `recent.json`: recently opened libraries ([`crate::recent`]).
//!
//! The folder is `%APPDATA%\Archivist` on Windows, `~/Library/Application
//! Support/Archivist` on macOS and `$XDG_CONFIG_HOME/archivist` (usually
//! `~/.config/archivist`) elsewhere. The environment variable [`HOME_ENV`]
//! (`ARCHIVIST_HOME`) overrides it; tests use that so they never touch the real folder.

use std::path::PathBuf;

/// Environment variable that overrides the settings folder.
pub const HOME_ENV: &str = "ARCHIVIST_HOME";

/// This user's Archivist settings folder (not created here), or `None` when the
/// platform has no config directory and [`HOME_ENV`] is not set.
pub fn dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(HOME_ENV).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    if cfg!(test) {
        // Unit tests of this crate never use the real folder.
        return Some(
            std::env::temp_dir().join(format!("archivist-test-home-{}", std::process::id())),
        );
    }
    default_dir()
}

/// The platform's settings folder, ignoring [`HOME_ENV`].
pub fn default_dir() -> Option<PathBuf> {
    let name = if cfg!(any(windows, target_os = "macos")) {
        "Archivist"
    } else {
        "archivist"
    };
    Some(dirs::config_dir()?.join(name))
}

/// This user's folder for state that belongs to this computer and must not roam with
/// the profile (the machine id, review C27): `%LOCALAPPDATA%\Archivist` on Windows,
/// the platform's local data folder elsewhere. [`HOME_ENV`] overrides it like [`dir`].
pub fn local_dir() -> Option<PathBuf> {
    if std::env::var_os(HOME_ENV).is_some_and(|v| !v.is_empty()) || cfg!(test) {
        return dir();
    }
    let name = if cfg!(any(windows, target_os = "macos")) {
        "Archivist"
    } else {
        "archivist"
    };
    Some(dirs::data_local_dir()?.join(name))
}

/// Point [`HOME_ENV`] at a fresh folder in the system temp dir, once per process, so
/// tests never read or write the real settings folder. Call it first in every test
/// that opens a library or touches per-user state. Not an API.
#[doc(hidden)]
pub fn isolate_for_tests() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dir = std::env::temp_dir().join(format!(
            "archivist-test-home-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        // Set before any other test thread reads the environment: every caller waits
        // on `ONCE` first.
        std::env::set_var(HOME_ENV, dir);
    });
}
