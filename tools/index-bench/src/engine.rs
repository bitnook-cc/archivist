//! What both engines answer, so the benchmark runs the same code over each.

use anyhow::Result;

/// A search hit: `(hash, n)` — the key a hit carries in the design (§4.1, I3).
pub type Hit = (Vec<u8>, i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// BM25 over the unstemmed and the stemmed text, exact matches boosted (§6.2).
    Combined,
    /// The stemmed text only (cheaper; for comparison).
    StemOnly,
}

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct TypoOutcome {
    /// Pages containing the misspelled word as typed.
    pub exact_doc_freq: u64,
    /// Best correction at edit distance 1 (most frequent), if any.
    pub suggestion: Option<String>,
    /// Pages found by the fallback search.
    pub hits: usize,
}

pub trait Engine {
    fn name(&self) -> &'static str;
    /// Prepares the catalog filter (a set of content hashes) for later searches.
    fn set_filter(&mut self, hashes: &[Vec<u8>]) -> Result<()>;
    /// All words on the same page, best `k` pages.
    fn search(&mut self, text: &str, filtered: bool, mode: Mode, k: usize) -> Result<Vec<Hit>>;
    /// An exact phrase, best `k` pages.
    fn phrase(&mut self, text: &str, filtered: bool, k: usize) -> Result<Vec<Hit>>;
    /// The typo fallback for a single word.
    fn typo(&mut self, word: &str, k: usize) -> Result<TypoOutcome>;
}
