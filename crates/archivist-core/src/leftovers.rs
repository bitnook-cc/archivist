//! Cleaning up what Organize leaves behind (design §8, "Leftovers"): folders whose files
//! were moved away, with nothing in them, or nothing that matters.
//!
//! A mistake here must never cost the user a file:
//!
//! - **Only folders Organize emptied** (its journals say which) and folders without any
//!   file are looked at.
//! - A folder counts only when **every** file under it is known not to matter: system junk
//!   (`Thumbs.db`), a picture or detail file whose identical copy lies with a movie or book
//!   of the library, or a small file of a type downloads come with (`.txt`, `.torrent`).
//!   Videos, subtitles, items' own files, online-only files, links and anything unknown
//!   keep their folder, and are only listed.
//! - **Nothing is deleted.** Folders go to the system's Recycle Bin ([`crate::trash`]);
//!   where there is none, they stay.
//! - Of folders that hold something else, single files can go, when the user picks them:
//!   never an item's own file, an online-only one or a link.
//! - What the user saw is what goes: a folder that changed since is left alone.

use crate::{
    catalog, cloud,
    delete::is_link,
    filing::fsops,
    folders,
    hash::ContentHash,
    index::sections::decode_text,
    journal::{self, EntryState},
    scan::{platform, walk},
    schema::path_key,
    thumbs, trash, video, Library, Result, META_DIR,
};

use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

/// Files downloads come with, that say nothing about what was downloaded.
const CLUTTER: &[&str] = &[
    "txt", "url", "website", "torrent", "nzb", "sfv", "md5", "srr", "par2",
];
/// A larger file is no note of a download.
const CLUTTER_MAX: u64 = 1 << 20;

/// Why a file in a leftover folder does not matter; `Other`: it may.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LeftoverFile {
    /// The operating system's (`Thumbs.db`).
    System,
    /// An identical file lies with an item of the library.
    Copy,
    /// Of a type downloads come with. Not proven: the user should look.
    Clutter,
    Other,
}

/// Why a single file can't be thrown away here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Bound {
    /// The own file of an item of the library.
    Item,
    /// Only in the cloud: it would be gone there.
    Online,
    /// A link, or nothing that can be read.
    Link,
}

/// A folder Organize left behind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftoverFolder {
    /// Catalog path.
    pub path: String,
    /// Its files, by path below it. Empty: nothing but folders.
    pub files: Vec<FoundFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FoundFile {
    pub path: String,
    pub size: u64,
    pub mtime: i64,
    pub kind: LeftoverFile,
    /// `None`: the user may throw it away.
    pub bound: Option<Bound>,
    /// Of a [`LeftoverFile::Copy`]: where an identical file stays.
    pub copy_of: Option<String>,
    /// Of a [`LeftoverFile::Clutter`]: its content, so the same note is judged once.
    pub hash: Option<ContentHash>,
}

/// What a file looks like, for the user to judge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Preview {
    /// `cut`: there is more.
    Text { text: String, cut: bool },
    /// A `data:` address.
    Image { url: String },
    /// Nothing to show for a file of this type, or it can't be read.
    None,
}

const PREVIEW_TEXT: u64 = 64 << 10;
const PREVIEW_IMAGE: u64 = 32 << 20;
const PREVIEW_PX: u32 = 640;

impl LeftoverFolder {
    /// The most doubtful of its files; `None` without any.
    pub fn kind(&self) -> Option<LeftoverFile> {
        self.files.iter().map(|f| f.kind).max()
    }

    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

/// What [`Library::leftovers`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Leftovers {
    /// Folders that can go: nothing in them, or nothing of kind [`LeftoverFile::Other`].
    pub folders: Vec<LeftoverFolder>,
    /// Emptied folders that hold something else: never cleaned up as a whole. Files
    /// directly in them.
    pub kept: Vec<LeftoverFolder>,
}

/// What a clean-up did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LeftoverReport {
    pub folders: usize,
    /// Files picked one by one.
    pub files: usize,
    pub bytes: u64,
    /// The user stopped it before the end.
    pub stopped: bool,
    /// `(path, why)`: left as they were.
    pub skipped: Vec<(String, String)>,
}

const CHANGED: &str = "it changed since you looked";

/// What the user picked, as shown.
enum Chosen<'a> {
    Folder(&'a LeftoverFolder),
    File(&'a FoundFile),
}

impl Chosen<'_> {
    fn is_as_seen(&self, abs: &Path) -> bool {
        match self {
            Chosen::Folder(folder) => {
                let mut left: HashMap<&str, (u64, i64)> = folder
                    .files
                    .iter()
                    .map(|f| (f.path.as_str(), (f.size, f.mtime)))
                    .collect();
                only_has(abs, "", &mut left).unwrap_or(false) && left.is_empty()
            }
            Chosen::File(file) => fs::symlink_metadata(fsops::long_path(abs))
                .is_ok_and(|m| (m.len(), walk::mtime_nanos(&m)) == (file.size, file.mtime)),
        }
    }
}

/// Whether every file under `dir` is one of `left`, unchanged; takes them out of it.
fn only_has(dir: &Path, below: &str, left: &mut HashMap<&str, (u64, i64)>) -> io::Result<bool> {
    let (files, dirs) = list(dir)?;
    for file in files {
        let now = file.meta.map(|m| (m.len(), walk::mtime_nanos(&m)));
        if now.is_none() || left.remove(format!("{below}{}", file.name).as_str()) != now {
            return Ok(false);
        }
    }
    for name in dirs {
        if !only_has(&dir.join(&name), &format!("{below}{name}/"), left)? {
            return Ok(false);
        }
    }
    Ok(true)
}

impl Library {
    /// Find the folders Organize left behind. Reads names and sizes, and the notes of
    /// downloads in them.
    pub fn leftovers(&self) -> Result<Leftovers> {
        self.ensure_no_pending_organize()?;
        Finder::new(self)?.run()
    }

    /// Move `folders` of `seen`, and single `files` (catalog paths) of its kept folders, to
    /// the Recycle Bin. What is not as it was in `seen` any more stays. `progress` is told
    /// how many of how many are done.
    pub fn leftovers_clean(
        &mut self,
        seen: &Leftovers,
        folders: &[String],
        files: &[String],
        progress: &(dyn Fn(usize, usize) + Sync),
        cancel: &AtomicBool,
    ) -> Result<LeftoverReport> {
        let now = self.leftovers()?;
        let going: HashSet<&str> = folders.iter().chain(files).map(String::as_str).collect();
        let mut report = LeftoverReport::default();
        let known = Known::load(self)?;
        let mut copies = Copies::default();
        let mut chosen: Vec<(String, Chosen)> = Vec::new();
        for folder in &seen.folders {
            if !folders.contains(&folder.path) {
                continue;
            }
            if !now.folders.contains(folder) {
                report.skipped.push((folder.path.clone(), CHANGED.into()));
            } else if !copies.verify(self, &known, folder, &going) {
                let why = "a copy elsewhere is not the same any more";
                report.skipped.push((folder.path.clone(), why.into()));
            } else {
                chosen.push((folder.path.clone(), Chosen::Folder(folder)));
            }
        }
        for folder in &seen.kept {
            let still = now.kept.iter().find(|f| f.path == folder.path);
            for file in folder.files.iter().filter(|f| f.bound.is_none()) {
                let path = format!("{}/{}", folder.path, file.path);
                if !files.contains(&path) {
                    continue;
                }
                if still.is_some_and(|f| f.files.contains(file)) {
                    chosen.push((path, Chosen::File(file)));
                } else {
                    report.skipped.push((path, CHANGED.into()));
                }
            }
        }
        let mut paths = Vec::new();
        chosen.retain(|(rel, ..)| match fsops::try_abs_path(self.roots(), rel) {
            Ok(path) => {
                paths.push(path);
                true
            }
            Err(e) => {
                report.skipped.push((rel.clone(), fsops::describe(&e)));
                false
            }
        });
        let mut gone = HashSet::new();
        let total = paths.len();
        // It can take minutes: each is looked at again right before it goes.
        let results = trash::trash(&paths, &mut |n| {
            progress(n, total);
            if cancel.load(Ordering::Acquire) {
                return Ok(false);
            }
            if chosen[n].1.is_as_seen(&paths[n]) {
                Ok(true)
            } else {
                Err(io::Error::other(CHANGED))
            }
        });
        report.stopped = results.len() < total;
        for ((path, what), result) in chosen.into_iter().zip(results) {
            match result {
                Ok(()) => match what {
                    Chosen::Folder(folder) => {
                        report.bytes += folder.bytes();
                        report.folders += 1;
                        gone.insert(path_key(&path));
                    }
                    Chosen::File(file) => {
                        report.bytes += file.size;
                        report.files += 1;
                    }
                },
                Err(e) => report.skipped.push((path, fsops::describe(&e))),
            }
        }
        if !gone.is_empty() {
            self.forget_copies(&gone)?;
        }
        Ok(report)
    }

    /// Show the file `path` (one [`Library::leftovers`] found). Never downloads it.
    pub fn leftovers_preview(&self, path: &str) -> Preview {
        fsops::try_abs_path(self.roots(), path)
            .and_then(|abs| preview(&abs))
            .unwrap_or(Preview::None)
    }

    /// The catalog forgets the second copies that went; their content is known by the
    /// copy that stays.
    fn forget_copies(&mut self, gone: &HashSet<String>) -> Result<()> {
        let tx = self.catalog_mut().conn_mut().transaction()?;
        let mut items: HashSet<i64> = HashSet::new();
        let all: Vec<(String, Option<i64>)> = tx
            .prepare("SELECT l.path, b.item_id FROM locations l JOIN blobs b ON b.hash = l.hash")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (path, item) in all {
            let key = path_key(&path);
            let around = std::iter::successors(Some(parent(&key)), |dir| Some(parent(dir)));
            if around
                .take_while(|dir| !dir.is_empty())
                .any(|dir| gone.contains(dir))
            {
                items.extend(item);
                tx.prepare_cached("DELETE FROM locations WHERE path = ?1")?
                    .execute([&path])?;
            }
        }
        catalog::refresh_fts(&tx, items)?;
        tx.commit()?;
        Ok(())
    }
}

fn preview(path: &Path) -> io::Result<Preview> {
    let path = fsops::long_path(path);
    let meta = fs::symlink_metadata(&path)?;
    if !meta.is_file() || is_link(&meta) {
        return Ok(Preview::None);
    }
    let mut file = cloud::open_local(&path)?;
    let name = path.to_string_lossy();
    if thumbs::cover::is_image_name(&name) && meta.len() <= PREVIEW_IMAGE {
        let mut bytes = Vec::new();
        file.take(PREVIEW_IMAGE).read_to_end(&mut bytes)?;
        let jpeg = thumbs::cover::decode(&bytes, None).and_then(|mut image| {
            if image.width().max(image.height()) > PREVIEW_PX {
                image = image.thumbnail(PREVIEW_PX, PREVIEW_PX);
            }
            thumbs::encode_jpeg(&image)
        });
        return Ok(jpeg.map_or(Preview::None, |jpeg| Preview::Image {
            url: format!("data:image/jpeg;base64,{}", crate::mcp::base64(&jpeg)),
        }));
    }
    let mut bytes = Vec::new();
    file.by_ref().take(PREVIEW_TEXT).read_to_end(&mut bytes)?;
    let cut = meta.len() > bytes.len() as u64;
    let utf16 = bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]);
    if !utf16 && bytes.contains(&0) {
        return Ok(Preview::None);
    }
    let text = match std::str::from_utf8(&bytes) {
        // An old text file: every byte is a character of its own.
        Err(e) if !utf16 && e.error_len().is_some() => {
            bytes.iter().map(|b| char::from(*b)).collect()
        }
        _ => decode_text(&bytes),
    };
    Ok(Preview::Text { text, cut })
}

fn hash_of(path: &Path) -> Option<ContentHash> {
    let mut file = cloud::open_local(&fsops::long_path(path)).ok()?;
    let mut hasher = blake3::Hasher::new();
    io::copy(&mut file, &mut hasher).ok()?;
    Some(ContentHash(hasher.finalize().into()))
}

/// Checks by content that copies are copies, each file read once.
#[derive(Default)]
struct Copies {
    hashes: HashMap<PathBuf, Option<ContentHash>>,
}

impl Copies {
    fn hash(&mut self, path: &Path) -> Option<ContentHash> {
        *self
            .hashes
            .entry(path.to_owned())
            .or_insert_with(|| hash_of(path))
    }

    /// Whether each copy in `folder` still equals one that stays with an item, outside
    /// every folder that is `going`.
    fn verify(
        &mut self,
        library: &Library,
        known: &Known,
        folder: &LeftoverFolder,
        going: &HashSet<&str>,
    ) -> bool {
        for file in folder.files.iter().filter(|f| f.kind == LeftoverFile::Copy) {
            let rel = format!("{}/{}", folder.path, file.path);
            let Some(keepers) = known.keepers(&rel) else {
                return false;
            };
            let Ok(path) = fsops::try_abs_path(library.roots(), &rel) else {
                return false;
            };
            let Some(hash) = self.hash(&path) else {
                return false;
            };
            let kept = keepers.iter().any(|keeper| {
                !going.iter().any(|dir| is_under(keeper, dir))
                    && fsops::try_abs_path(library.roots(), keeper)
                        .is_ok_and(|p| self.hash(&p) == Some(hash))
            });
            if !kept {
                return false;
            }
        }
        true
    }
}

struct KnownFile {
    hash: ContentHash,
    /// It is an item's own, not something that came with one.
    own: bool,
    /// It may count as a copy.
    copyable: bool,
    size: u64,
    mtime: i64,
}

/// What the catalog knows about files.
struct Known {
    /// By [`path_key`].
    files: HashMap<String, KnownFile>,
    /// Content → its paths that lie with an item.
    with_item: HashMap<ContentHash, Vec<String>>,
}

impl Known {
    fn load(library: &Library) -> Result<Known> {
        let conn = library.catalog().conn();
        let mut stmt = conn.prepare(
            "SELECT l.path, l.hash, COALESCE(b.role, ''), COALESCE(i.status, ''), l.size, l.mtime
             FROM locations l JOIN blobs b ON b.hash = l.hash LEFT JOIN items i ON i.id = b.item_id
             WHERE l.state = 'present'",
        )?;
        type Row = (String, ContentHash, String, String, i64, i64);
        let rows: Vec<Row> = stmt
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        // Folders with an item's own file: what lies in them, or one folder below
        // (`Subs/`), lies with an item.
        let homes: HashSet<&str> = rows
            .iter()
            .filter(|(_, _, role, status, ..)| {
                role != "extra" && matches!(status.as_str(), "accepted" | "filed" | "proposed")
            })
            .map(|(path, ..)| parent(path))
            .collect();
        let mut files = HashMap::new();
        let mut with_item: HashMap<ContentHash, Vec<String>> = HashMap::new();
        for (path, hash, role, status, size, mtime) in &rows {
            let dir = parent(path);
            // The library folder is everyone's.
            let home = |dir: &str| !folders::inner(dir).is_empty() && homes.contains(dir);
            if home(dir) || home(parent(dir)) {
                with_item.entry(*hash).or_default().push(path.clone());
            }
            let copyable = role == "extra" && !video::is_video(path) && !video::is_subtitle(path);
            files.insert(
                path_key(path),
                KnownFile {
                    hash: *hash,
                    own: role != "extra" && !status.is_empty(),
                    copyable,
                    size: *size as u64,
                    mtime: *mtime,
                },
            );
        }
        Ok(Known { files, with_item })
    }

    /// Where identical files lie with an item, if `path` may count as a copy at all.
    fn keepers(&self, path: &str) -> Option<Vec<&str>> {
        let file = self.files.get(&path_key(path))?;
        let around = format!("{}/", parent(path));
        let keepers: Vec<&str> = self
            .with_item
            .get(&file.hash)?
            .iter()
            .map(String::as_str)
            .filter(|p| !p.starts_with(&around))
            .collect();
        (file.copyable && !keepers.is_empty()).then_some(keepers)
    }
}

/// Whether `path` is the folder `dir` or in it, whatever the case.
fn is_under(path: &str, dir: &str) -> bool {
    let (path, dir) = (path_key(path), path_key(dir));
    path.strip_prefix(&dir)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The folder of a catalog path (`""`: the library folder).
fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

struct Finder<'a> {
    library: &'a Library,
    known: Known,
    filter: walk::Filter,
    /// Folders Organize moved files out of ([`path_key`]).
    vacated: HashSet<String>,
    inbox: String,
    out: Leftovers,
}

impl<'a> Finder<'a> {
    fn new(library: &'a Library) -> Result<Finder<'a>> {
        let mut vacated = HashSet::new();
        for journal in journal::load_all(&library.meta_dir())? {
            for entry in &journal.entries {
                if entry.state == EntryState::Done {
                    vacated.insert(path_key(parent(&entry.from)));
                }
            }
        }
        // A folder of the library itself is not "emptied" by a loose file that left it.
        vacated.retain(|dir| !folders::inner(dir).is_empty());
        let config = library.config();
        Ok(Finder {
            library,
            known: Known::load(library)?,
            filter: walk::Filter::new(&config.scan)?,
            vacated,
            inbox: path_key(config.filing.inbox.trim_matches('/')),
            out: Leftovers::default(),
        })
    }

    fn run(mut self) -> Result<Leftovers> {
        let roots = self.library.roots().clone();
        let extra = roots
            .extra()
            .filter_map(|(prefix, path)| Some((prefix, path?)));
        for (prefix, base) in std::iter::once(("", roots.main())).chain(extra) {
            // The library folder itself stays, whatever is in it.
            let (_, dirs) = match list(base) {
                Ok(listed) => listed,
                Err(e) if !prefix.is_empty() => {
                    tracing::warn!(%e, prefix, "folder not available");
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            for name in dirs {
                let rel = folders::join(prefix, &name);
                if let Some(folder) = self.look(&base.join(&name), &rel) {
                    self.out.folders.push(folder);
                }
            }
        }
        // The last look at them: only now is it known which notes matter.
        for folder in &mut self.out.folders {
            for file in &mut folder.files {
                let rel = format!("{}/{}", folder.path, file.path);
                match file.kind {
                    LeftoverFile::Copy => {
                        file.copy_of = self
                            .known
                            .keepers(&rel)
                            .and_then(|k| k.first().map(|p| (*p).to_owned()));
                    }
                    LeftoverFile::Clutter => {
                        file.hash = fsops::try_abs_path(&roots, &rel)
                            .ok()
                            .and_then(|path| hash_of(&path));
                    }
                    _ => {}
                }
            }
        }
        self.out.folders.sort_by(|a, b| a.path.cmp(&b.path));
        self.out.kept.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(self.out)
    }

    /// The folder `rel` with everything in it when all of it can go; else `None`, with the
    /// folders in it that can go noted.
    fn look(&mut self, abs: &Path, rel: &str) -> Option<LeftoverFolder> {
        let name = rel.rsplit('/').next().unwrap_or(rel);
        // Other programs' (`.git`), left out by the user's rules, another library, or left
        // as it is on purpose: not looked into.
        if name.starts_with('.')
            || walk::is_junk(name)
            || self.filter.ignored(folders::inner(rel), name)
            || abs.join(META_DIR).is_dir()
            || self.library.config().organize.keeps(rel)
        {
            return None;
        }
        let (names, dirs) = list(abs).ok()?;
        let mut whole = path_key(rel) != self.inbox;
        let mut below = Vec::new();
        for dir in &dirs {
            match self.look(&abs.join(dir), &format!("{rel}/{dir}")) {
                Some(folder) => below.push(folder),
                None => whole = false,
            }
        }
        let mut files = Vec::new();
        for file in names {
            let (kind, bound) = match &file.meta {
                Some(meta) => (
                    self.kind_of(rel, &file.name, meta),
                    self.bound(rel, &file.name, meta),
                ),
                None => (LeftoverFile::Other, Some(Bound::Link)),
            };
            files.push(FoundFile {
                path: file.name,
                size: file.meta.as_ref().map_or(0, fs::Metadata::len),
                mtime: file.meta.as_ref().map_or(0, walk::mtime_nanos),
                kind,
                bound,
                copy_of: None,
                hash: None,
            });
        }
        // `Heat (1995)/Subs`: Organize emptied the folder around it.
        let emptied =
            self.vacated.contains(&path_key(rel)) || self.vacated.contains(&path_key(parent(rel)));
        if files.iter().any(|f| f.kind == LeftoverFile::Other) {
            whole = false;
            let item_here = files.iter().any(|f| {
                let known = self
                    .known
                    .files
                    .get(&path_key(&format!("{rel}/{}", f.path)));
                known.is_some_and(|file| {
                    let here = |p: &String| parent(p) == rel || parent(parent(p)) == rel;
                    self.known
                        .with_item
                        .get(&file.hash)
                        .is_some_and(|l| l.iter().any(here))
                })
            });
            if emptied && !item_here {
                self.out.kept.push(LeftoverFolder {
                    path: rel.to_owned(),
                    files: files.clone(),
                });
            }
        } else if !emptied && files.iter().any(|f| f.kind != LeftoverFile::System) {
            whole = false;
        }
        if !whole {
            // Notes beside something else are not Organize's leftovers, unless it moved
            // something out of that very folder.
            let vacated = &self.vacated;
            self.out.folders.extend(below.into_iter().filter(|f| {
                f.kind() < Some(LeftoverFile::Clutter)
                    || vacated.iter().any(|dir| is_under(dir, &f.path))
            }));
            return None;
        }
        for folder in below {
            let sub = folder.path[rel.len() + 1..].to_owned();
            files.extend(folder.files.into_iter().map(|f| FoundFile {
                path: format!("{sub}/{}", f.path),
                ..f
            }));
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Some(LeftoverFolder {
            path: rel.to_owned(),
            files,
        })
    }

    fn bound(&self, dir: &str, name: &str, meta: &fs::Metadata) -> Option<Bound> {
        if platform::is_placeholder(meta) {
            return Some(Bound::Online);
        }
        let known = self.known.files.get(&path_key(&format!("{dir}/{name}")));
        known.is_some_and(|f| f.own).then_some(Bound::Item)
    }

    fn kind_of(&self, dir: &str, name: &str, meta: &fs::Metadata) -> LeftoverFile {
        if walk::is_junk(name) {
            return LeftoverFile::System;
        }
        if platform::is_placeholder(meta) || name.starts_with('.') {
            return LeftoverFile::Other;
        }
        let rel = format!("{dir}/{name}");
        if let Some(file) = self.known.files.get(&path_key(&rel)) {
            let same = file.size == meta.len() && file.mtime == walk::mtime_nanos(meta);
            return if same && self.known.keepers(&rel).is_some() {
                LeftoverFile::Copy
            } else {
                LeftoverFile::Other
            };
        }
        let ext = name.rsplit_once('.').map(|(_, ext)| ext.to_lowercase());
        if ext.is_some_and(|e| CLUTTER.contains(&e.as_str())) && meta.len() <= CLUTTER_MAX {
            LeftoverFile::Clutter
        } else {
            LeftoverFile::Other
        }
    }
}

struct Listed {
    name: String,
    /// `None`: a link, something unreadable or no plain file.
    meta: Option<fs::Metadata>,
}

/// The files and folders in `dir`. A link counts as a file nothing is known about; a name
/// that is no Unicode fails the folder.
fn list(dir: &Path) -> io::Result<(Vec<Listed>, Vec<String>)> {
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for entry in fs::read_dir(fsops::long_path(dir))? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "a name is not Unicode"))?;
        let meta = fs::symlink_metadata(entry.path()).ok();
        match meta {
            Some(m) if m.is_dir() && !is_link(&m) => dirs.push(name),
            Some(m) if m.is_file() && (!is_link(&m) || platform::is_placeholder(&m)) => {
                files.push(Listed {
                    name,
                    meta: Some(m),
                });
            }
            _ => files.push(Listed { name, meta: None }),
        }
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    dirs.sort();
    Ok((files, dirs))
}
