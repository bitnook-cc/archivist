//! A read-only library handle (design §3, "Reading while the library is open"):
//! for commands that only read the catalog (`archivist ls`, search, the index worker),
//! so they work while the app or another command has the library open.
//!
//! [`ReadOnlyLibrary`] is a separate type from [`Library`] rather than a mode of it, so
//! writing is impossible by construction: it has no `&mut` methods, never hands out
//! the [`Catalog`] (whose `&self` methods include a few writers), and exposes only the
//! read queries listed below. Underneath, the catalog connection is opened with
//! SQLite's read-only flag ([`Catalog::open_readonly`]), so even a write that got past
//! the types would fail.
//!
//! ```no_run
//! # fn main() -> archivist_core::Result<()> {
//! let library = archivist_core::Library::open_read_only("/books")?;
//! let items = library.items_count(&archivist_core::ItemFilter::default())?;
//! # Ok(()) }
//! ```
//!
//! ```compile_fail
//! # fn f(library: &archivist_core::ReadOnlyLibrary) {
//! library.catalog_mut(); // no writer API: does not compile
//! # }
//! ```
//!
//! ```compile_fail
//! # fn f(library: &archivist_core::ReadOnlyLibrary) {
//! library.catalog().meta_set("key", "value"); // the catalog is not handed out
//! # }
//! ```

#[cfg(doc)]
use crate::Library;
use crate::{
    backup::RESTORE_MARKER,
    catalog::{
        Catalog, ContentFilter, ContentState, DuplicateGroup, ItemCursor, ItemDetail, ItemFilter,
        ItemPage, LocationInfo, Stats, CATALOG_FILE, MIGRATIONS,
    },
    journal::{self, HistoryEntry},
    library::{self, LibraryConfig, LocationWarning, META_DIR, META_LIBRARY_ID},
    ontology::TreeNode,
    review::{SuggestionCursor, SuggestionFilter, SuggestionPage},
    ContentHash, Error, Result,
};
use std::path::{Path, PathBuf};

/// A library opened for reading only ([`ReadOnlyLibrary::open`]). It takes no library
/// lock and writes no machine stamp, so any number can be open next to the one
/// [`Library`] that writes, in this process or another. It sees each transaction the
/// writer commits from its next query on (SQLite WAL; on a network share, the rollback
/// journal, where a query waits while a write commits).
#[derive(Debug)]
pub struct ReadOnlyLibrary {
    root: PathBuf,
    roots: crate::folders::Roots,
    config: LibraryConfig,
    catalog: Catalog,
}

impl ReadOnlyLibrary {
    /// Open the library at `root` for reading: read `library.toml` and open the catalog
    /// read-only. Unlike [`Library::open`] it takes no lock, writes no stamp, takes no
    /// snapshot, runs no migration and recovers nothing; it never creates or changes a
    /// file in the library (SQLite may create the catalog's `-wal`/`-shm` companions,
    /// as any reader does). Fails with:
    /// - [`Error::NotLibrary`] / [`Error::UnsupportedFormat`] for `library.toml`;
    /// - [`Error::RestorePending`] while a catalog restore is unfinished (a writing open
    ///   finishes it);
    /// - [`Error::CatalogMissing`] when there is no catalog (it is never created here);
    /// - [`Error::CatalogNeedsUpgrade`] for a catalog at an older schema version (a
    ///   writing open migrates it), [`Error::UnsupportedCatalog`] for a newer one;
    /// - [`Error::WrongCatalog`] for a catalog of another library.
    pub fn open(root: impl AsRef<Path>) -> Result<ReadOnlyLibrary> {
        let root = root.as_ref();
        let config = library::read_config(root)?;
        let meta = root.join(META_DIR);
        if meta.join(RESTORE_MARKER).exists() {
            return Err(Error::RestorePending);
        }
        let path = meta.join(CATALOG_FILE);
        if !path.is_file() {
            return Err(Error::CatalogMissing { path });
        }
        let catalog = Catalog::open_readonly(&path).map_err(|e| match e {
            Error::UnsupportedCatalog { found, supported } if found < supported => {
                Error::CatalogNeedsUpgrade { found, supported }
            }
            other => other,
        })?;
        debug_assert_eq!(catalog.schema_version().ok(), Some(MIGRATIONS.len()));
        if catalog
            .meta_get(META_LIBRARY_ID)?
            .is_some_and(|id| id != config.id)
        {
            return Err(Error::WrongCatalog { path });
        }
        Ok(ReadOnlyLibrary {
            root: root.to_owned(),
            roots: crate::folders::Roots::of(root, &config),
            config,
            catalog,
        })
    }

    /// The library folder.
    /// The catalog, for the read queries of this crate ([`crate::assistant`]).
    pub(crate) fn catalog_ref(&self) -> &Catalog {
        &self.catalog
    }

    /// The library's `.archivist/` folder.
    pub fn meta_dir(&self) -> PathBuf {
        self.root.join(META_DIR)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// See [`Library::folders`].
    pub fn folders(&self) -> Result<Vec<crate::folders::LibraryFolder>> {
        crate::folders::folders_at(&self.catalog, &self.config, &self.roots)
    }

    /// See [`Library::roots`].
    pub fn roots(&self) -> &crate::folders::Roots {
        &self.roots
    }

    /// The library's stable id (`library.toml`).
    pub fn id(&self) -> &str {
        &self.config.id
    }

    /// Settings from `library.toml`, as read when opened.
    pub fn config(&self) -> &LibraryConfig {
        &self.config
    }

    /// See [`Library::location_warning`].
    pub fn location_warning(&self) -> Option<LocationWarning> {
        library::location_warning(&self.root)
    }

    /// The catalog's SQLite journal mode (`wal`, or `delete` on a network share).
    pub fn journal_mode(&self) -> Result<String> {
        self.catalog.journal_mode()
    }

    /// See [`Catalog::items_query`].
    pub fn items_query(
        &self,
        filter: &ItemFilter,
        after: Option<&ItemCursor>,
        limit: usize,
    ) -> Result<ItemPage> {
        self.catalog.items_query(filter, after, limit)
    }

    /// See [`Catalog::items_count`].
    pub fn items_count(&self, filter: &ItemFilter) -> Result<u64> {
        self.catalog.items_count(filter)
    }

    /// See [`Catalog::item_get`].
    pub fn item_get(&self, uid: &str) -> Result<Option<ItemDetail>> {
        self.catalog.item_get(uid)
    }

    /// See [`Catalog::item_uid_by_hash`].
    pub fn item_uid_by_hash(&self, hash: &ContentHash) -> Result<Option<String>> {
        self.catalog.item_uid_by_hash(hash)
    }

    /// See [`Catalog::locations_by_hash`].
    pub fn locations_by_hash(&self, hash: &ContentHash) -> Result<Vec<LocationInfo>> {
        self.catalog.locations_by_hash(hash)
    }

    /// See [`Catalog::content_states`] (the search index's eligibility and filters).
    pub fn content_states(&self, filter: Option<&ContentFilter>) -> Result<Vec<ContentState>> {
        self.catalog.content_states(filter)
    }

    /// See [`Catalog::page_counts`] (the search index's estimate).
    pub fn page_counts(&self) -> Result<std::collections::HashMap<ContentHash, u32>> {
        self.catalog.page_counts()
    }

    /// See [`Catalog::node_resolve_path`].
    pub fn node_resolve_path(&self, names: &[&str]) -> Result<Option<Vec<i64>>> {
        self.catalog.node_resolve_path(names)
    }

    /// See [`Catalog::node_find`].
    pub fn node_find(&self, type_id: &str, name: &str) -> Result<Option<i64>> {
        self.catalog.node_find(type_id, name)
    }

    /// See [`Catalog::resolve_hash`].
    pub fn resolve_hash(&self, prefix: &str) -> Result<ContentHash> {
        self.catalog.resolve_hash(prefix)
    }

    /// See [`Catalog::stats`].
    pub fn stats(&self) -> Result<Stats> {
        self.catalog.stats()
    }

    /// See [`Catalog::duplicates`].
    pub fn duplicates(&self) -> Result<Vec<DuplicateGroup>> {
        self.catalog.duplicates()
    }

    /// See [`Catalog::ontology_tree`].
    pub fn ontology_tree(&self) -> Result<Vec<TreeNode>> {
        self.catalog.ontology_tree()
    }

    /// See [`Catalog::suggestions_list`].
    pub fn suggestions_list(
        &self,
        filter: &SuggestionFilter,
        after: Option<&SuggestionCursor>,
        limit: usize,
    ) -> Result<SuggestionPage> {
        self.catalog.suggestions_list(filter, after, limit)
    }

    /// Applied plans, newest first (see [`Library::history_list`]); read from the
    /// journal files, which are never repaired or adopted here.
    pub fn history_list(&self) -> Result<Vec<HistoryEntry>> {
        journal::history_at(&self.root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Library;

    /// Defence in depth behind the types: the connection itself refuses writes.
    #[test]
    fn the_connection_refuses_writes() {
        crate::home::isolate_for_tests();
        let dir = tempfile::tempdir().unwrap();
        drop(Library::create(dir.path(), "Test", "comics").unwrap());
        let library = ReadOnlyLibrary::open(dir.path()).unwrap();
        let err = library.catalog.meta_set("probe", "1").unwrap_err();
        assert!(
            matches!(&err, Error::Sqlite(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ReadOnly)),
            "{err:?}"
        );
        assert_eq!(library.catalog.meta_get("probe").unwrap(), None);
    }
}
