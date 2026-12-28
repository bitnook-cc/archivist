//! Walking the library tree: which files are part of the library and how their paths
//! are normalized (relative, `/`-separated, NFC; design §3).

use super::{platform, ProgressSink, ScanPhase, ScanProgress};
use crate::{
    folders::{join, split, Roots},
    library::ScanConfig,
    Error, Result, META_DIR,
};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::{
    collections::HashSet,
    fs::Metadata,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::UNIX_EPOCH,
};
use unicode_normalization::UnicodeNormalization;
use walkdir::{DirEntry, WalkDir};

/// File and folder names that are never part of a library (compared case-insensitively).
const JUNK_NAMES: &[&str] = &[
    "thumbs.db",
    "ehthumbs.db",
    "desktop.ini",
    ".ds_store",
    "$recycle.bin",
    "system volume information",
];

/// Suffix of macOS iCloud placeholder stubs (`.Name.pdf.icloud` stands for `Name.pdf`).
const ICLOUD_SUFFIX: &str = ".icloud";

/// How often (in files) the walk reports progress.
const WALK_PROGRESS_EVERY: usize = 500;

/// A file found by the walk.
#[derive(Debug, Clone)]
pub(crate) struct FileEntry {
    /// Absolute path on disk (what to open).
    pub abs: PathBuf,
    /// Catalog path: relative, `/`-separated, NFC.
    pub rel: String,
    /// Relative, `/`-separated path as spelled on disk (differs from `rel` only in
    /// Unicode normalization).
    pub disk_rel: String,
    pub size: u64,
    /// Nanoseconds since the Unix epoch.
    pub mtime: i64,
    pub file_key: Option<String>,
    /// Cloud placeholder whose content is not on disk: record it, don't read it.
    pub placeholder: bool,
}

/// Result of a walk.
#[derive(Debug, Default)]
pub(crate) struct WalkOutcome {
    /// Files, sorted by `rel`, unique.
    pub files: Vec<FileEntry>,
    /// `(path, message)` for entries that could not be read.
    pub errors: Vec<(String, String)>,
    /// Relative folders that could not be listed; their known contents must not be
    /// marked missing.
    pub unreadable_dirs: Vec<String>,
    pub cancelled: bool,
    /// The root itself could not be listed.
    pub root_error: Option<String>,
    /// Zero-length files left out (they all share one hash; review C14).
    pub skipped_empty: usize,
    /// Files at a filing temporary name (`.archivist-<id>-<n>.tmp`): left behind by an
    /// interrupted Organize. Not part of the library (dotfiles), but reported.
    pub parked: Vec<String>,
    /// Names of the additional folders that are not there.
    pub unavailable_folders: Vec<String>,
}

/// Compiled filter rules from `library.toml` `[scan]`.
#[derive(Debug)]
pub(crate) struct Filter {
    /// Lowercase extensions without the dot; empty = all files.
    extensions: HashSet<String>,
    /// Globs containing `/`, matched against the whole relative path.
    path_globs: GlobSet,
    /// Globs without `/`, matched against each file or folder name (like `.gitignore`).
    name_globs: GlobSet,
}

impl Filter {
    /// Compile the scan config; bad globs are reported as [`Error::InvalidGlob`].
    pub fn new(config: &ScanConfig) -> Result<Filter> {
        let extensions = config
            .extensions
            .iter()
            .map(|ext| ext.trim().trim_start_matches('.').to_lowercase())
            .filter(|ext| !ext.is_empty())
            .collect();
        let mut paths = GlobSetBuilder::new();
        let mut names = GlobSetBuilder::new();
        for pattern in &config.ignore {
            let glob = GlobBuilder::new(pattern.trim_start_matches('/'))
                .literal_separator(true)
                .case_insensitive(true)
                .build()
                .map_err(|e| Error::InvalidGlob(format!("{pattern}: {e}")))?;
            if pattern.contains('/') {
                paths.add(glob);
            } else {
                names.add(glob);
            }
        }
        let build = |b: GlobSetBuilder| b.build().map_err(|e| Error::InvalidGlob(e.to_string()));
        Ok(Filter {
            extensions,
            path_globs: build(paths)?,
            name_globs: build(names)?,
        })
    }

    pub(crate) fn ignored(&self, rel: &str, name: &str) -> bool {
        self.name_globs.is_match(name) || self.path_globs.is_match(rel)
    }

    fn extension_allowed(&self, name: &str) -> bool {
        if self.extensions.is_empty() {
            return true;
        }
        match name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => self.extensions.contains(&ext.to_lowercase()),
            _ => false,
        }
    }
}

pub(crate) fn is_junk(name: &str) -> bool {
    JUNK_NAMES
        .iter()
        .any(|junk| name.eq_ignore_ascii_case(junk))
}

/// `.Name.pdf.icloud` → `Name.pdf`.
fn icloud_target(name: &str) -> Option<&str> {
    let inner = name.strip_prefix('.')?.strip_suffix(ICLOUD_SUFFIX)?;
    (!inner.is_empty()).then_some(inner)
}

/// Relative path of `path` under `root` as spelled on disk, `/`-separated; `None` if a
/// component is not UTF-8. The catalog path is its NFC form.
fn relative_path(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

fn display_rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Modification time as nanoseconds since the Unix epoch (negative before 1970).
pub(crate) fn mtime_nanos(metadata: &Metadata) -> i64 {
    let Ok(modified) = metadata.modified() else {
        return 0;
    };
    match modified.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_nanos()).unwrap_or(i64::MAX),
        Err(before) => i64::try_from(before.duration().as_nanos()).map_or(i64::MIN, |n| -n),
    }
}

/// Walk the library folder and its additional ones, and return the library's files.
pub(crate) fn walk(
    roots: &Roots,
    filter: &Filter,
    progress: &dyn ProgressSink,
    cancel: &AtomicBool,
) -> WalkOutcome {
    let mut out = WalkOutcome::default();
    walk_folder(&mut out, roots.main(), "", filter, progress, cancel);
    if out.root_error.is_some() {
        return out;
    }
    for (prefix, path) in roots.extra() {
        if out.cancelled {
            break;
        }
        let name = prefix.trim_end_matches(':').to_owned();
        // Not there (a drive that is off): nothing may be concluded about its files.
        let Some(path) = path.filter(|p| p.is_dir()) else {
            out.unreadable_dirs.push(prefix.to_owned());
            out.unavailable_folders.push(name);
            continue;
        };
        if crate::folders::is_library(path) {
            out.unreadable_dirs.push(prefix.to_owned());
            out.errors.push((
                prefix.to_owned(),
                "skipped: this folder has become a library of its own".into(),
            ));
            continue;
        }
        walk_folder(&mut out, path, prefix, filter, progress, cancel);
        if let Some(message) = out.root_error.take() {
            out.unreadable_dirs.push(prefix.to_owned());
            out.errors.push((prefix.to_owned(), message));
            out.unavailable_folders.push(name);
        }
    }
    finish(&mut out);
    out
}

/// Walk one folder of the library; the catalog paths of its files start with `prefix`.
fn walk_folder(
    out: &mut WalkOutcome,
    root: &Path,
    prefix: &str,
    filter: &Filter,
    progress: &dyn ProgressSink,
    cancel: &AtomicBool,
) {
    let within = |rel: String| join(prefix, &rel);
    let keep = |entry: &DirEntry| keep_entry(root, filter, entry);
    let mut walker = WalkDir::new(root).follow_links(false).into_iter();

    while let Some(next) = walker.next() {
        if cancel.load(Ordering::Relaxed) {
            out.cancelled = true;
            break;
        }
        let entry = match next {
            Ok(entry) => entry,
            Err(e) => {
                let path = e.path().map(|p| display_rel(root, p)).unwrap_or_default();
                if e.depth() == 0 {
                    // The library folder itself cannot be read (drive unplugged, share
                    // dropped): nothing may be concluded about its contents.
                    out.root_error = Some(e.to_string());
                    break;
                }
                if e.io_error().is_some() && !path.is_empty() {
                    // A folder we could not list (or an entry we could not stat).
                    // Catalog paths are NFC, so compare in NFC.
                    out.unreadable_dirs.push(within(path.nfc().collect()));
                }
                out.errors.push((within(path), e.to_string()));
                continue;
            }
        };
        if entry.depth() > 0 && !keep(&entry) {
            if entry.file_type().is_file() {
                let rel = display_rel(root, entry.path());
                if crate::filing::is_temp_name(&rel) {
                    out.parked.push(within(rel.nfc().collect()));
                }
            }
            if entry.file_type().is_dir() {
                walker.skip_current_dir();
            }
            continue;
        }
        // Only the names of additional folders end with a colon (possible on Linux only).
        if entry.depth() == 1 && !split(&display_rel(root, entry.path())).0.is_empty() {
            out.errors.push((
                display_rel(root, entry.path()),
                "skipped: its name ends with a colon".into(),
            ));
            if entry.file_type().is_dir() {
                walker.skip_current_dir();
            }
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        if let Some(mut file) = file_entry(root, filter, &entry, &mut out.errors, prefix) {
            file.rel = within(file.rel);
            file.disk_rel = within(file.disk_rel);
            if file.size == 0 && !file.placeholder {
                out.skipped_empty += 1;
                continue;
            }
            out.files.push(file);
            if out.files.len().is_multiple_of(WALK_PROGRESS_EVERY) {
                progress.progress(ScanProgress {
                    phase: ScanPhase::Walking,
                    done: out.files.len() as u64,
                    total: 0,
                    current_path: out.files.last().map(|f| f.rel.clone()),
                });
            }
        }
    }
}

fn finish(out: &mut WalkOutcome) {
    // Sort and drop placeholder stubs whose real file is also present. Two real files
    // whose names differ only in Unicode normalization (possible on NTFS) share one
    // catalog path: the second is reported, never silently dropped.
    out.files
        .sort_by(|a, b| a.rel.cmp(&b.rel).then(a.placeholder.cmp(&b.placeholder)));
    let mut kept: Vec<FileEntry> = Vec::with_capacity(out.files.len());
    for file in std::mem::take(&mut out.files) {
        match kept.last() {
            Some(prev) if prev.rel == file.rel => {
                if !prev.placeholder && !file.placeholder && prev.disk_rel != file.disk_rel {
                    out.errors.push((
                        file.disk_rel.clone(),
                        format!(
                            "skipped: its name differs from {} only in Unicode normalization",
                            prev.disk_rel
                        ),
                    ));
                }
            }
            _ => kept.push(file),
        }
    }
    out.files = kept;
}

/// Whether the current rules leave the catalog path `rel` out of the library: a dot or
/// junk name on the way, an ignore glob, the extension filter, or a nested library
/// (review C5: such files are excluded, not missing).
pub(crate) fn excluded(roots: &Roots, filter: &Filter, rel: &str) -> bool {
    let (folder, rel) = split(rel);
    let Ok(root) = roots.base(folder) else {
        return false;
    };
    let parts: Vec<&str> = rel.split('/').collect();
    let Some((name, dirs)) = parts.split_last() else {
        return false;
    };
    let mut prefix = String::new();
    for dir in dirs {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(dir);
        if is_junk(dir) || dir.starts_with('.') || filter.ignored(&prefix, dir) {
            return true;
        }
        if root.join(&prefix).join(META_DIR).is_dir() {
            return true;
        }
    }
    is_junk(name) || !filter.extension_allowed(name) || filter.ignored(rel, name)
}

/// A file's stat as the scan sees it, for [`super::changes`].
pub(crate) struct Stat {
    pub rel: String,
    pub abs: std::path::PathBuf,
    pub size: u64,
    pub mtime: i64,
    pub placeholder: bool,
}

/// The files a scan would take at `path` (catalog path `rel`): itself, or everything in
/// it when it is a folder. Nothing is read.
pub(crate) fn stats_at(roots: &Roots, filter: &Filter, path: &Path, rel: &str) -> Vec<Stat> {
    let (prefix, inside) = split(rel);
    let Ok(root) = roots.base(prefix) else {
        return Vec::new();
    };
    // Left out on the way there (`.archivist`, an ignored folder, a nested library).
    let mut dir = String::new();
    for part in inside
        .split('/')
        .rev()
        .skip(1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        if !dir.is_empty() {
            dir.push('/');
        }
        dir.push_str(part);
        if is_junk(part)
            || part.starts_with('.')
            || filter.ignored(&dir, part)
            || root.join(&dir).join(META_DIR).is_dir()
        {
            return Vec::new();
        }
    }
    WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| keep_entry(root, filter, e))
        .flatten()
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| file_entry(root, filter, &e, &mut Vec::new(), prefix))
        .map(|f| Stat {
            rel: join(prefix, &f.rel),
            abs: f.abs,
            size: f.size,
            mtime: f.mtime,
            placeholder: f.placeholder,
        })
        .collect()
}

/// Folder/file-name level filtering, applied before descending.
fn keep_entry(root: &Path, filter: &Filter, entry: &DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy();
    if is_junk(&name) {
        return false;
    }
    let is_dir = entry.file_type().is_dir();
    if name.starts_with('.') && (is_dir || icloud_target(&name).is_none()) {
        return false; // dotfiles, including `.archivist/`
    }
    if is_dir {
        if entry.path().join(META_DIR).is_dir() {
            return false; // nested library
        }
        let rel = display_rel(root, entry.path());
        return !filter.ignored(&rel, &name);
    }
    true
}

/// Build the entry for a regular file, or `None` if it is filtered out or unreadable.
fn file_entry(
    root: &Path,
    filter: &Filter,
    entry: &DirEntry,
    errors: &mut Vec<(String, String)>,
    prefix: &str,
) -> Option<FileEntry> {
    let Some(mut disk_rel) = relative_path(root, entry.path()) else {
        errors.push((
            join(prefix, &display_rel(root, entry.path())),
            "file name is not valid Unicode".into(),
        ));
        return None;
    };
    let disk_name = entry.file_name().to_string_lossy();
    let stub_target = icloud_target(&disk_name).map(str::to_owned);
    if let Some(target) = &stub_target {
        let parent_len = disk_rel.rfind('/').map_or(0, |i| i + 1);
        disk_rel.truncate(parent_len);
        disk_rel.push_str(target);
    }
    let rel: String = disk_rel.nfc().collect();
    let name = rel.rsplit('/').next().unwrap_or(&rel).to_owned();
    if !filter.extension_allowed(&name) || filter.ignored(&rel, &name) {
        return None;
    }
    let metadata = match entry.metadata() {
        Ok(metadata) => metadata,
        Err(e) => {
            errors.push((join(prefix, &rel), e.to_string()));
            return None;
        }
    };
    Some(FileEntry {
        abs: entry.path().to_owned(),
        size: metadata.len(),
        mtime: mtime_nanos(&metadata),
        file_key: if stub_target.is_some() {
            None
        } else {
            platform::file_key(entry.path(), &metadata)
        },
        placeholder: stub_target.is_some() || platform::is_placeholder(&metadata),
        rel,
        disk_rel,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icloud_stub_names() {
        assert_eq!(icloud_target(".Book.pdf.icloud"), Some("Book.pdf"));
        assert_eq!(icloud_target("Book.pdf.icloud"), None);
        assert_eq!(icloud_target(".icloud"), None);
    }

    #[test]
    fn extension_filter_is_case_insensitive() {
        let filter = Filter::new(&ScanConfig {
            extensions: vec!["PDF".into(), ".cbz".into()],
            ignore: vec![],
            ..ScanConfig::default()
        })
        .unwrap();
        assert!(filter.extension_allowed("a.pdf"));
        assert!(filter.extension_allowed("a.CBZ"));
        assert!(!filter.extension_allowed("a.txt"));
        assert!(!filter.extension_allowed("pdf"));
        assert!(!filter.extension_allowed(".pdf"));
    }

    #[test]
    fn name_and_path_globs() {
        let filter = Filter::new(&ScanConfig {
            extensions: vec![],
            ignore: vec!["*.tmp".into(), "**/Scans in progress/**".into()],
            ..ScanConfig::default()
        })
        .unwrap();
        assert!(filter.ignored("deep/x.tmp", "x.tmp"));
        assert!(filter.ignored("A/Scans in progress/b.cbz", "b.cbz"));
        assert!(!filter.ignored("A/Scans/b.cbz", "b.cbz"));
        assert!(Filter::new(&ScanConfig {
            extensions: vec![],
            ignore: vec!["a[".into()],
            ..ScanConfig::default()
        })
        .is_err());
    }
}
