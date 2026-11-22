//! The search engine behind the text store (`docs/indexing.md` §10 Q7, decided: SQLite
//! FTS5 behind a small trait so Tantivy can replace it later).
//!
//! The trait covers only the full-text engine: add the units of one generation of a
//! hash, remove a hash, search a parsed [`Query`] with an optional hash filter, report
//! its size, rebuild from stored text (`INDEX_VERSION`), and keep its helpers (the typo
//! vocabulary) up to date. The text store, queue, generations and outcomes stay in
//! SQLite for any engine (`index::store`). The FTS5 engine lives in the store's
//! database and joins the caller's transaction, so a document is one transaction; a
//! Tantivy engine would follow the write order of §4.3 instead.
//!
//! A unit is indexed with its searchable text (running heads left out, §3.1), its
//! outline heading (searched, and boosted) and a weight (lower for a poor text layer).

use super::query::Query;
use crate::{ContentHash, Result};
use rusqlite::Connection;

/// One generation of one content hash, as stored (`docs` row).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitsKey {
    pub hash: ContentHash,
    /// Generation: 1, 2, … per hash, never reused (§4.3).
    pub gen: u32,
    /// The text store's id of this generation (its `docs` row). Engines that live in the
    /// store's database may use it to key their rows; it is never shown or cited.
    pub doc: i64,
}

/// One unit as the engine indexes it, owned (a rebuild reads these from the store).
#[derive(Debug, Clone, PartialEq)]
pub struct UnitData {
    pub n: u32,
    /// The searchable text: the stored text without its running heads.
    pub text: String,
    /// Outline path of the unit ("Combat › Grappling"), searched and boosted.
    pub heading: Option<String>,
    /// Multiplies the unit's score: 1.0, or [`super::clean::POOR_WEIGHT`] for a poor
    /// text layer.
    pub weight: f64,
}

impl UnitData {
    pub fn as_text(&self) -> UnitText<'_> {
        UnitText {
            n: self.n,
            text: &self.text,
            heading: self.heading.as_deref(),
            weight: self.weight,
        }
    }
}

/// One generation's units as stored, for a rebuild.
pub type StoredDoc = (UnitsKey, Vec<UnitData>);

/// The searchable parts of one unit (a PDF page, an EPUB or text section).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UnitText<'a> {
    /// Physical 0-based page index (PDF) or section number.
    pub n: u32,
    /// The searchable text (running heads already left out).
    pub text: &'a str,
    /// Outline path: matches here count, and rank higher than in the text.
    pub heading: Option<&'a str>,
    /// Multiplies the unit's score (1.0 normally; less for a poor text layer).
    pub weight: f64,
}

impl<'a> UnitText<'a> {
    /// A unit with only text, weight 1.
    pub fn plain(n: u32, text: &'a str) -> UnitText<'a> {
        UnitText {
            n,
            text,
            heading: None,
            weight: 1.0,
        }
    }
}

/// A unit that matched, best first: `(hash, gen, n)` — never a row id (§4.1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UnitHit {
    pub hash: ContentHash,
    pub gen: u32,
    pub n: u32,
    /// Higher is better; only comparable within one search.
    pub score: f64,
}

/// A misspelled word that found nothing, and the close spelling searched instead
/// ("Did you mean…").
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Correction {
    pub from: String,
    pub to: String,
}

/// What one engine search found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EngineResults {
    pub hits: Vec<UnitHit>,
    /// Typo fallback applied to the query (empty when every word was found).
    pub corrections: Vec<Correction>,
}

/// A full-text engine over the units of the text store. Every method gets the store's
/// connection: inside the caller's transaction for writes; a read transaction for
/// searches.
pub trait SearchEngine: Send + Sync {
    /// Short name for status output (`fts5`).
    fn name(&self) -> &'static str;

    /// Create the engine's tables if they do not exist.
    fn create(&self, conn: &Connection) -> Result<()>;

    /// Make `units` of `key` searchable: a unit matches when its text or its heading
    /// does, heading matches rank higher, and its score is multiplied by its weight.
    /// Called inside the transaction that writes them to the text store; the hash's
    /// earlier generations have been removed first.
    fn add(&self, conn: &Connection, key: &UnitsKey, units: &[UnitText<'_>]) -> Result<()>;

    /// Remove every unit of `hash` (all generations). Called before the text store's
    /// rows of `hash` are deleted, in the same transaction.
    fn remove(&self, conn: &Connection, hash: &ContentHash) -> Result<()>;

    /// The best `limit` units matching `query`, restricted to `filter` when given
    /// (an empty filter matches nothing). Exact matches rank above stemmed ones; a
    /// positive word that matches nothing anywhere is replaced by a close spelling from
    /// the vocabulary, when there is one (reported in [`EngineResults::corrections`]).
    fn search(
        &self,
        conn: &Connection,
        query: &Query,
        filter: Option<&[ContentHash]>,
        limit: usize,
    ) -> Result<EngineResults>;

    /// Bytes the engine's data takes on disk (an estimate where it shares a file).
    fn size(&self, conn: &Connection) -> Result<u64>;

    /// Drop everything and index the given units again (an `INDEX_VERSION` change):
    /// `next` yields one generation's units at a time, `None` when done.
    fn rebuild(
        &self,
        conn: &Connection,
        next: &mut dyn FnMut() -> Result<Option<StoredDoc>>,
    ) -> Result<()>;

    /// After a batch of changes: bring helpers such as the typo vocabulary up to date.
    fn maintain(&self, conn: &Connection) -> Result<()>;
}
