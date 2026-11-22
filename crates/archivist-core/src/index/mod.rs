//! Search inside books (`docs/indexing.md`, phases 1a and 1b; design §6.6).
//!
//! The index holds **content only**, keyed by content hash: the cleaned text of each
//! page of each PDF and of each section of each EPUB or plain-text / HTML file
//! (zstd-compressed), page labels, outline headings and the outline, plus the search
//! engine's tables (SQLite FTS5 behind [`SearchEngine`]). Everything the catalog knows
//! (place, tags, title, file type, reading status) is looked up in the catalog at query
//! time, so the index never goes stale when the user edits the catalog.
//!
//! - [`store`]: where a library's index lives on this computer, the per-computer switch,
//!   the text store and the document transaction;
//! - [`engine`] / [`fts`]: the engine trait and its FTS5 implementation;
//! - [`query`]: the query language and Archivist's query tree;
//! - [`clean`]: text clean-up at extraction (hyphens, ligatures, running heads,
//!   quality, storefront watermarks);
//! - [`sections`]: EPUB and plain-text / HTML files as sections with spine locators;
//! - [`worker`]: an indexing pass (reconcile with the catalog, verified reads, writes);
//! - [`search`]: searching with catalog filters, book-counted limits, snippets and
//!   citations;
//! - [`manage`]: the estimate, the one-time prompt, every index on this computer
//!   (list, delete, the 90-day rule) and "Delete unused text now".
//!
//! ```no_run
//! # fn main() -> archivist_core::Result<()> {
//! use archivist_core::{index, ReadOnlyLibrary};
//! let library = ReadOnlyLibrary::open("/books")?;
//! let mut writer = index::TextIndex::open_writer(&library)?;
//! let cancel = std::sync::atomic::AtomicBool::new(false);
//! index::Worker::new(&library, &mut writer, None).run(&archivist_core::NoProgress, &cancel)?;
//! let reader = index::open_for_search(&library)?;
//! let found = index::search(&library, &reader, "grapple", &index::SearchOptions::default())?;
//! # Ok(()) }
//! ```

pub mod clean;
pub mod engine;
pub mod fts;
pub mod manage;
pub mod query;
pub mod search;
pub mod sections;
pub mod store;
pub mod worker;

#[cfg(test)]
mod conformance;
#[cfg(test)]
mod tests;

pub use engine::{
    Correction, EngineResults, SearchEngine, StoredDoc, UnitData, UnitHit, UnitText, UnitsKey,
};
pub use fts::Fts5Engine;
pub use manage::{Coverage, Estimate, IndexEntry, Indexes, Overview};
pub use query::{parse, Query, Term};
pub use search::{
    page, parse_citation, search, BookHit, Citation, Locator, PageHit, PageText, SearchOptions,
    SearchResults,
};
pub use store::{index_folder, set_switch, switch, IndexFolder, Switch, TextIndex};
pub use worker::{
    text_kind, IndexPhase, IndexProgress, IndexReport, IndexSink, Worker, WorkerOptions,
};

use crate::{Error, ReadOnlyLibrary, Result};
use serde::Serialize;
use std::{collections::BTreeMap, path::PathBuf, time::Duration};

/// Version of the extractor and the clean-up rules (§3.2): bumping it re-reads files
/// in the background (a new generation per hash). 2: running heads, quality scores,
/// storefront watermarks; EPUB and text sections.
pub const TEXT_VERSION: i64 = 2;
/// Version of the search schema and analyzers (§3.2): bumping it rebuilds the engine
/// from the stored text when the index is next opened for writing (no file is read).
/// 2: headings searched and boosted, running heads left out, poor pages down-weighted.
pub const INDEX_VERSION: i64 = 2;
/// How long the text of orphaned content (missing, excluded, superseded) is kept
/// before it is purged (§4.6, decided: 30 days).
pub const ORPHAN_RETENTION: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Open the index of `library` for searching: [`Error::NoIndex`] when this computer has
/// none yet.
pub fn open_for_search(library: &ReadOnlyLibrary) -> Result<TextIndex> {
    TextIndex::open_reader(library)?.ok_or(Error::NoIndex)
}

/// Coverage of a library's index on this computer (`archivist index --status`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct IndexStatus {
    /// The per-computer switch is on.
    pub enabled: bool,
    pub folder: Option<PathBuf>,
    /// This library is a copy of the one at this root; it has its own index.
    pub copy_of: Option<String>,
    /// An index exists on this computer.
    pub exists: bool,
    pub engine: String,
    /// PDFs, EPUBs and text files with a present location.
    pub eligible: u64,
    /// Of those, with text at the current `TEXT_VERSION`.
    pub indexed: u64,
    /// Documents and pages stored (searchable or orphaned).
    pub documents: u64,
    pub pages: u64,
    /// Waiting in the queue, and of those refused until a later time (changed since
    /// the last scan).
    pub queued: u64,
    pub deferred: u64,
    /// Files only online, never indexed: indexed once they are on this computer.
    pub online_only_waiting: u64,
    /// Recorded outcomes (`declined`, `crashed`) at this `TEXT_VERSION`.
    pub outcomes: BTreeMap<String, u64>,
    /// Orphaned hashes (kept for the retention period, not searchable).
    pub orphans: u64,
    /// Bytes on disk (database and its log).
    pub bytes: u64,
}

/// What this computer's index of `library` covers (reads only; no lock).
pub fn status(library: &ReadOnlyLibrary) -> Result<IndexStatus> {
    let folder = index_folder(library.id(), library.root(), false)?;
    let mut status = IndexStatus {
        enabled: switch(library.id(), library.root()).enabled,
        folder: Some(folder.path.clone()),
        copy_of: folder.copy_of.clone(),
        ..IndexStatus::default()
    };
    let states = library.content_states(None)?;
    let pdfs: Vec<_> = states
        .iter()
        .filter(|s| text_kind(&s.media_type).is_some())
        .collect();

    status.eligible = pdfs.iter().filter(|s| s.present > 0).count() as u64;
    let Some(index) = TextIndex::open_reader_at(folder)? else {
        status.online_only_waiting = pdfs
            .iter()
            .filter(|s| s.present == 0 && s.pending > 0)
            .count() as u64;
        return Ok(status);
    };
    status.exists = true;
    status.engine = index.engine().name().to_owned();
    let conn = index.conn();
    let count = |sql: &str| -> Result<u64> { Ok(conn.query_row(sql, [], |r| r.get(0))?) };
    status.documents = count("SELECT count(*) FROM docs")?;
    status.pages = count("SELECT count(*) FROM units")?;
    status.queued = count("SELECT count(*) FROM queue")?;
    status.deferred = conn.query_row(
        "SELECT count(*) FROM queue WHERE not_before > ?1",
        [store::now()],
        |r| r.get(0),
    )?;
    status.orphans = count("SELECT count(*) FROM orphans")?;
    {
        let mut stmt = conn.prepare(
            "SELECT result, count(*) FROM outcomes WHERE text_version = ?1 GROUP BY result",
        )?;
        let rows = stmt.query_map([TEXT_VERSION], |r| Ok((r.get(0)?, r.get(1)?)))?;
        for row in rows {
            let (result, n): (String, u64) = row?;
            status.outcomes.insert(result, n);
        }
    }
    for state in &pdfs {
        let doc = index.doc(&state.hash)?;
        let current = doc.as_ref().is_some_and(|d| d.text_version >= TEXT_VERSION);
        if state.present > 0 && current {
            status.indexed += 1;
        }
        if state.present == 0 && state.pending > 0 && doc.is_none() {
            status.online_only_waiting += 1;
        }
    }
    status.bytes = index.bytes();
    Ok(status)
}
