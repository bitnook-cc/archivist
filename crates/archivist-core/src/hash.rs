//! Content hashes (design §4.1): BLAKE3, 32 raw bytes in SQLite, shown as `b3:` + hex.

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// Prefix used whenever a hash is shown to people or written to text formats.
pub const HASH_PREFIX: &str = "b3:";

/// A BLAKE3 content hash: the identity of a blob.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContentHash(pub [u8; 32]);

impl ContentHash {
    /// Lowercase hex without the `b3:` prefix.
    pub fn to_hex(&self) -> String {
        let mut out = String::with_capacity(64);
        for byte in self.0 {
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0xf)]));
        }
        out
    }

    /// The first `chars` hex digits with the `b3:` prefix, for compact display.
    pub fn short(&self, chars: usize) -> String {
        let hex = self.to_hex();
        format!("{HASH_PREFIX}{}", &hex[..chars.min(hex.len())])
    }

    /// Parse a full hash, with or without the `b3:` prefix.
    pub fn parse(text: &str) -> Option<ContentHash> {
        let nibbles = parse_nibbles(text)?;
        if nibbles.len() != 64 {
            return None;
        }
        let mut out = [0u8; 32];
        for (i, pair) in nibbles.chunks(2).enumerate() {
            out[i] = (pair[0] << 4) | pair[1];
        }
        Some(ContentHash(out))
    }

    /// Inclusive range `[lo, hi]` of hashes starting with the given hex prefix
    /// (with or without `b3:`). `None` if the prefix is empty, too long or not hex.
    pub fn prefix_range(prefix: &str) -> Option<(ContentHash, ContentHash)> {
        let nibbles = parse_nibbles(prefix)?;
        if nibbles.is_empty() || nibbles.len() > 64 {
            return None;
        }
        let mut lo = [0u8; 32];
        let mut hi = [0xffu8; 32];
        for (i, nibble) in nibbles.iter().enumerate() {
            let byte = i / 2;
            if i % 2 == 0 {
                lo[byte] = nibble << 4;
                hi[byte] = (nibble << 4) | 0x0f;
            } else {
                lo[byte] |= nibble;
                hi[byte] = (hi[byte] & 0xf0) | nibble;
            }
        }
        Some((ContentHash(lo), ContentHash(hi)))
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

fn parse_nibbles(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    let hex = text.strip_prefix(HASH_PREFIX).unwrap_or(text);
    hex.chars()
        .map(|c| c.to_digit(16).and_then(|d| u8::try_from(d).ok()))
        .collect()
}

impl From<blake3::Hash> for ContentHash {
    fn from(hash: blake3::Hash) -> Self {
        ContentHash(*hash.as_bytes())
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{HASH_PREFIX}{}", self.to_hex())
    }
}

impl fmt::Debug for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.short(16))
    }
}

impl Serialize for ContentHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ContentHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        ContentHash::parse(&text)
            .ok_or_else(|| serde::de::Error::custom(format!("invalid content hash {text:?}")))
    }
}

impl ToSql for ContentHash {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::Borrowed(ValueRef::Blob(&self.0)))
    }
}

impl FromSql for ContentHash {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let bytes = value.as_blob()?;
        let array: [u8; 32] = bytes
            .try_into()
            .map_err(|_| FromSqlError::InvalidBlobSize {
                expected_size: 32,
                blob_size: bytes.len(),
            })?;
        Ok(ContentHash(array))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_and_parse_round_trip() {
        let hash = ContentHash::from(blake3::hash(b"hello"));
        let text = hash.to_string();
        assert!(text.starts_with("b3:"));
        assert_eq!(text.len(), 3 + 64);
        assert_eq!(ContentHash::parse(&text), Some(hash));
        assert_eq!(ContentHash::parse(&hash.to_hex()), Some(hash));
        assert_eq!(ContentHash::parse("b3:abc"), None);
        assert_eq!(ContentHash::parse(&"z".repeat(64)), None);
    }

    #[test]
    fn prefix_range_brackets_matching_hashes() {
        let hash = ContentHash::from(blake3::hash(b"hello"));
        for len in 1..=64 {
            let prefix = &hash.to_hex()[..len];
            let (lo, hi) = ContentHash::prefix_range(prefix).unwrap();
            assert!(lo <= hash && hash <= hi, "prefix length {len}");
        }
        let (lo, hi) = ContentHash::prefix_range("b3:a").unwrap();
        assert_eq!(lo.0[0], 0xa0);
        assert_eq!(hi.0[0], 0xaf);
        assert!(ContentHash::prefix_range("").is_none());
        assert!(ContentHash::prefix_range("xyz").is_none());
    }
}
