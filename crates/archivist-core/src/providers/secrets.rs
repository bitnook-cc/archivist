//! API keys of HTTP tag providers (design §7.3, review D1).
//!
//! Keys live in the OS keychain (macOS Keychain, Windows Credential Manager) under the
//! service `archivist`, with the **origin** of the endpoint they were entered for as
//! the account: the endpoint's origin **and path** ([`key_scope`],
//! `https://gateway.example/v1/me`; review P5). A provider only ever asks for the key of
//! its own endpoint, so a `library.toml` that points a provider elsewhere (another host,
//! or another path on the same host) finds no key: a key is never sent to another
//! endpoint. Keys never go over plain HTTP to another computer ([`may_send_key`]).
//! (Built-in services have no path, so their keys keep the origin as the account.)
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

/// The host of a URL or origin (`http://[::1]:8080/x` → `::1`, brackets removed).
fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
    if let Some(v6) = authority.strip_prefix('[') {
        return v6.split(']').next().unwrap_or_default();
    }
    match authority.rfind(':') {
        Some(i) => &authority[..i],
        None => authority,
    }
}

/// Whether `url` (an origin or endpoint) is this machine: the name `localhost`, or a
/// host that **parses as** a loopback IP address (`127.0.0.1`, `127.1.2.3`, `::1`).
/// A name that merely starts with `127.` (`127.0.0.1.example.com`) is not
/// (review P3). The one classifier for core and the app.
pub fn is_loopback(url: &str) -> bool {
    let host = host_of(url).trim_end_matches('.');
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// Whether a key may be sent to `endpoint` at all (review P5): over `https`, or to this
/// machine. A key never travels unencrypted over the network.
pub fn may_send_key(endpoint: &str) -> Result<bool> {
    let origin = origin(endpoint)?;
    Ok(origin.starts_with("https://") || is_loopback(&origin))
}

/// What a key is saved for and sent to (review P5): the endpoint's origin plus its path
/// (`https://Gateway.example/v1/me/` → `https://gateway.example/v1/me`), the keychain
/// account. A key saved for `/v1/me` is never sent to `/v1/someone-else` on the same
/// host. Endpoints with a query, a fragment or `.`/`..` segments are refused (they
/// would make the path ambiguous).
pub fn key_scope(endpoint: &str) -> Result<String> {
    let invalid = |why: &str| Error::Provider(format!("invalid endpoint {endpoint}: {why}"));
    let origin = origin(endpoint)?;
    let rest = endpoint.trim().split_once("://").map_or("", |(_, r)| r);
    if rest.contains(['?', '#']) {
        return Err(invalid("no query or fragment, please"));
    }
    let path = rest.find('/').map_or("", |i| &rest[i..]);
    let dots = |segment: &str| {
        let decoded = segment.to_ascii_lowercase().replace("%2e", ".");
        decoded == "." || decoded == ".."
    };
    if path.split('/').any(dots) {
        return Err(invalid("'.' and '..' are not allowed in the path"));
    }
    let path = path.trim_end_matches('/');
    Ok(format!("{origin}{path}"))
}

/// The secret saved for `endpoint` (its [`key_scope`]), or `None` when there is none or
/// when a key may not be sent there ([`may_send_key`]).
pub(crate) fn key_for(store: &dyn SecretStore, endpoint: &str) -> Result<Option<String>> {
    if !may_send_key(endpoint)? {
        return Ok(None);
    }
    store.get(&key_scope(endpoint)?)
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

    /// Review P3: a name that starts with `127.` is not this computer.
    #[test]
    fn loopback_is_parsed_not_prefix_matched() {
        assert!(!is_loopback("http://127.0.0.1.example.com/v1"));
        assert!(!is_loopback("http://127.evil.net"));
        assert!(!is_loopback("http://localhost.example.com"));
        assert!(is_loopback("http://127.1.2.3:8080/v1"));
        assert!(is_loopback("http://[::1]:11434"));
        assert!(is_loopback("http://LOCALHOST:11434/v1"));
        assert!(!is_loopback("http://[::2]"));
        assert!(!is_loopback("http://10.0.0.1"));
    }

    /// Review P5: keys are bound to the full endpoint and never go out over plain HTTP.
    #[test]
    fn keys_are_scoped_to_the_endpoint_path() {
        assert_eq!(
            key_scope("https://Gateway.example:443/v1/me/").unwrap(),
            "https://gateway.example/v1/me"
        );
        assert_ne!(
            key_scope("https://gateway.example/v1/me").unwrap(),
            key_scope("https://gateway.example/v1/someone-else").unwrap()
        );
        assert_eq!(
            key_scope("https://metron.cloud").unwrap(),
            "https://metron.cloud"
        );
        assert!(key_scope("https://x.example/v1/../other").is_err());
        assert!(key_scope("https://x.example/v1/%2E%2E/other").is_err());
        assert!(key_scope("https://x.example/v1?k=1").is_err());
        let store = MemorySecrets::new();
        store.set("https://gateway.example/v1/me", "k").unwrap();
        assert_eq!(
            key_for(&store, "https://gateway.example/v1/me/")
                .unwrap()
                .as_deref(),
            Some("k")
        );
        assert_eq!(
            key_for(&store, "https://gateway.example/v1/someone-else").unwrap(),
            None
        );
        assert_eq!(key_for(&store, "https://gateway.example").unwrap(), None);
        // Plain HTTP: never to another computer; to this one, fine.
        store.set("http://gateway.example/v1/me", "k").unwrap();
        assert_eq!(
            key_for(&store, "http://gateway.example/v1/me").unwrap(),
            None
        );
        assert!(!may_send_key("http://gateway.example/v1").unwrap());
        assert!(may_send_key("http://localhost:11434/v1").unwrap());
        assert!(may_send_key("https://gateway.example/v1").unwrap());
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
