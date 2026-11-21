//! A small least-recently-used cache of page bytes with a memory cap, one per open
//! book. Pages are encoded images (JPEG, PNG…), so a few dozen fit easily.

use std::{collections::VecDeque, sync::Arc};

/// Page bytes, shared between the cache and a response being sent.
pub type Bytes = Arc<Vec<u8>>;

#[derive(Debug)]
pub struct PageCache<K, M = &'static str> {
    cap: u64,
    used: u64,
    /// Most recently used last.
    entries: VecDeque<(K, Bytes, M)>,
}

impl<K: PartialEq + Clone, M: Clone> PageCache<K, M> {
    /// A cache holding at most `cap` bytes (a single larger page is not kept).
    pub fn new(cap: u64) -> PageCache<K, M> {
        PageCache {
            cap,
            used: 0,
            entries: VecDeque::new(),
        }
    }

    /// The page under `key`, now the most recently used.
    pub fn get(&mut self, key: &K) -> Option<(Bytes, M)> {
        let at = self.entries.iter().position(|(k, _, _)| k == key)?;
        let entry = self.entries.remove(at)?;
        let out = (entry.1.clone(), entry.2.clone());
        self.entries.push_back(entry);
        Some(out)
    }

    pub fn contains(&self, key: &K) -> bool {
        self.entries.iter().any(|(k, _, _)| k == key)
    }

    /// Keep `bytes` under `key`, dropping the least recently used pages over the cap.
    pub fn put(&mut self, key: K, bytes: Bytes, meta: M) {
        if let Some(at) = self.entries.iter().position(|(k, _, _)| *k == key) {
            if let Some((_, old, _)) = self.entries.remove(at) {
                self.used -= old.len() as u64;
            }
        }
        let size = bytes.len() as u64;
        if size > self.cap {
            return;
        }
        while self.used + size > self.cap {
            match self.entries.pop_front() {
                Some((_, old, _)) => self.used -= old.len() as u64,
                None => break,
            }
        }
        self.used += size;
        self.entries.push_back((key, bytes, meta));
    }

    /// Bytes held.
    pub fn used(&self) -> u64 {
        self.used
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(n: usize) -> Bytes {
        Arc::new(vec![0; n])
    }

    #[test]
    fn least_recently_used_pages_go_first() {
        let mut c = PageCache::new(10);
        c.put(1, page(4), "image/png");
        c.put(2, page(4), "image/png");
        assert!(c.get(&1).is_some()); // 1 is now newer than 2
        c.put(3, page(4), "image/png");
        assert!(!c.contains(&2));
        assert!(c.contains(&1) && c.contains(&3));
        assert_eq!(c.used(), 8);
        // Too large to keep at all.
        c.put(4, page(11), "image/png");
        assert!(!c.contains(&4));
        // Replacing a key frees its old bytes.
        c.put(1, page(2), "image/jpeg");
        assert_eq!(c.used(), 6);
        assert_eq!(c.get(&1).unwrap().1, "image/jpeg");
        assert_eq!(c.len(), 2);
    }
}
