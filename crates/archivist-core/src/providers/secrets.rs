//! API keys of HTTP tag providers (design §7.3, review D1).
//!
//! Keys live in the OS keychain (macOS Keychain, Windows Credential Manager) under the
//! service `archivist`, with the **origin** of the endpoint they were entered for as
//! the account (`https://api.openai.com`). A provider only ever asks for the key of its
//! own endpoint's origin, so a `library.toml` that points a provider elsewhere finds no
//! key: a key is never sent to another endpoint.
//!
//! Everything goes through [`SecretStore`], so tests use [`MemorySecrets`] and never
//! touch the real keychain.

use crate::{Error, Result};
use std::{collections::HashMap, sync::Mutex};

/// Keychain service name of Archivist's keys.
pub const KEYCHAIN_SERVICE: &str = "archivist";

/// Where API keys are kept, by account (an endpoint origin, see [`origin`]).
pub trait SecretStore: Send + Sync {
    fn get(&self, account: &str) -> Result<Option<String>>;
    fn set(&self, account: &str, secret: &str) -> Result<()>;
    /// Remove the secret; no error if there is none.
    fn delete(&self, account: &str) -> Result<()>;
}

/// The OS keychain (via the `keyring` crate).
#[derive(Debug, Clone, Copy, Default)]
pub struct KeychainSecrets;

fn keychain_error(e: keyring::Error) -> Error {
    Error::Provider(format!("keychain: {e}"))
}

impl SecretStore for KeychainSecrets {
    fn get(&self, account: &str) -> Result<Option<String>> {
        let entry = keyring::Entry::new(KEYCHAIN_SERVICE, account).map_err(keychain_error)?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(keychain_error(e)),
        }
    }

    fn set(&self, account: &str, secret: &str) -> Result<()> {
        keyring::Entry::new(KEYCHAIN_SERVICE, account)
            .and_then(|entry| entry.set_password(secret))
            .map_err(keychain_error)
    }

    fn delete(&self, account: &str) -> Result<()> {
        let entry = keyring::Entry::new(KEYCHAIN_SERVICE, account).map_err(keychain_error)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(keychain_error(e)),
        }
    }
}

/// An in-memory store (tests, or a session that must not persist keys).
#[derive(Debug, Default)]
pub struct MemorySecrets {
    secrets: Mutex<HashMap<String, String>>,
}

impl MemorySecrets {
    pub fn new() -> MemorySecrets {
        MemorySecrets::default()
    }
}

impl SecretStore for MemorySecrets {
    fn get(&self, account: &str) -> Result<Option<String>> {
        let secrets = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        Ok(secrets.get(account).cloned())
    }

    fn set(&self, account: &str, secret: &str) -> Result<()> {
        let mut secrets = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        secrets.insert(account.to_owned(), secret.to_owned());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<()> {
        let mut secrets = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        secrets.remove(account);
        Ok(())
    }
}

/// The origin of an `http`/`https` URL: lowercase scheme and host, port only when it
/// is not the scheme's default (`https://API.example.com:443/v1` →
/// `https://api.example.com`). URLs with user info (`https://user@host`) are refused.
pub fn origin(url: &str) -> Result<String> {
    let invalid = |why: &str| Error::Provider(format!("invalid endpoint {url}: {why}"));
    let url = url.trim();
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| invalid("expected http:// or https://"))?;
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" => "80",
        "https" => "443",
        _ => return Err(invalid("expected http:// or https://")),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err(invalid("credentials in the URL are not allowed"));
    }
    if authority.is_empty() {
        return Err(invalid("no host"));
    }
    let authority = authority.to_ascii_lowercase();
    // `[::1]:8080`, `host:8080`, `host`.
    let (host, port) = match authority.rfind(':') {
        Some(i) if !authority[i..].contains(']') => (&authority[..i], Some(&authority[i + 1..])),
        _ => (authority.as_str(), None),
    };
    if host.is_empty() {
        return Err(invalid("no host"));
    }
    match port {
        Some(port) if !port.chars().all(|c| c.is_ascii_digit()) || port.is_empty() => {
            Err(invalid("bad port"))
        }
        Some(port) if port != default_port => Ok(format!("{scheme}://{host}:{port}")),
        _ => Ok(format!("{scheme}://{host}")),
    }
}

/// Whether `origin` is this machine (`localhost`, `127.0.0.1`, `[::1]`).
pub(crate) fn is_loopback(origin: &str) -> bool {
    let host = origin.split_once("://").map_or(origin, |(_, h)| h);
    let host = match host.rfind(':') {
        Some(i) if !host[i..].contains(']') => &host[..i],
        _ => host,
    };
    matches!(host, "localhost" | "[::1]") || host.starts_with("127.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_are_normalized() {
        assert_eq!(
            origin("https://API.example.com:443/v1/").unwrap(),
            "https://api.example.com"
        );
        assert_eq!(
            origin("http://localhost:11434/v1").unwrap(),
            "http://localhost:11434"
        );
        assert_eq!(origin("http://[::1]:80/x").unwrap(), "http://[::1]");
        assert_eq!(origin("http://[::1]:8080").unwrap(), "http://[::1]:8080");
        assert!(origin("https://user:pw@example.com").is_err());
        assert!(origin("ftp://example.com").is_err());
        assert!(origin("example.com").is_err());
        assert_ne!(
            origin("https://example.com").unwrap(),
            origin("https://example.com.evil.net").unwrap()
        );
        assert!(is_loopback("http://127.0.0.1:5000"));
        assert!(is_loopback("http://localhost"));
        assert!(!is_loopback("https://api.openai.com"));
    }

    #[test]
    fn memory_store_round_trips() {
        let store = MemorySecrets::new();
        assert_eq!(store.get("a").unwrap(), None);
        store.set("a", "k").unwrap();
        assert_eq!(store.get("a").unwrap().as_deref(), Some("k"));
        store.delete("a").unwrap();
        store.delete("a").unwrap();
        assert_eq!(store.get("a").unwrap(), None);
    }
}
