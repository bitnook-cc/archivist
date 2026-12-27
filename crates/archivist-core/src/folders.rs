//! Libraries with several folders: the library folder (the primary one, with
//! `.archivist/`) and additional folders anywhere else, on other drives too.
//!
//! An additional folder has a name in the library, and the files in it have catalog paths
//! that start with that name and a colon: `Movies 2:/Heat (1995)/Heat (1995).mkv`. No real
//! folder can be called that on Windows or macOS, so such a path is never mistaken for one
//! in the library folder, and [`inner`] tells the part that means something (what a
//! file's folders say about it) without knowing the library.
//!
//! `library.toml` names the folders (`[[folders]]`); *where they are* is kept per computer
//! (`library-folders.json` in the user's settings, [`crate::home::local_dir`]). Drive
//! letters differ between computers, and a `library.toml` that came from somewhere else can
//! never point Archivist at a folder the user did not choose here (as with look-ups, which
//! need this computer's consent). The path in `library.toml` is only shown as a hint.
//!
//! A folder that is not there (a drive that is off, a computer it was never set up on) is
//! *unavailable*: scans leave its files as they were, nothing is planned or moved in it.
//! Organize keeps every file in the folder it is in.

use crate::{
    library::{self, Library, LibraryConfig, META_DIR},
    Error, ForgetReport, Result,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};

/// An additional folder in `library.toml` (`[[folders]]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderConfig {
    /// Its name in the library, unique, never changed (catalog paths start with it).
    pub name: String,
    /// Where it was on the computer that added it: a hint for people, never used.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
}

/// An additional folder and where it is on this computer ([`Library::folders`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryFolder {
    pub name: String,
    /// Where it is on this computer; `None`: never set up here.
    pub path: Option<PathBuf>,
    /// Where it was on the computer that added it.
    pub hint: String,
    /// It is there now.
    pub available: bool,
    /// Items with a file in it.
    pub items: u64,
}

/// Split a catalog path into the folder's prefix (`"Movies 2:"`, or `""` for the library
/// folder) and the path inside that folder.
pub fn split(path: &str) -> (&str, &str) {
    let (first, rest) = path.split_once('/').unwrap_or((path, ""));
    if first.len() > 1 && first.ends_with(':') {
        (first, rest)
    } else {
        ("", path)
    }
}

/// `path` inside its folder: what its folder names say, without the additional folder's
/// own name (`Movies 2:/Heat (1995)/a.mkv` → `Heat (1995)/a.mkv`).
pub fn inner(path: &str) -> &str {
    split(path).1
}

/// The catalog path of `inner` in the folder with this prefix (see [`split`]).
pub fn join(prefix: &str, inner: &str) -> String {
    match (prefix, inner) {
        ("", inner) => inner.to_owned(),
        (prefix, "") => prefix.to_owned(),
        (prefix, inner) => format!("{prefix}/{inner}"),
    }
}

/// The folders of a library on this computer: turns catalog paths into real ones.
#[derive(Debug, Clone)]
pub struct Roots {
    main: PathBuf,
    /// Prefix (`Movies 2:`) → where it is here.
    extra: Vec<(String, Option<PathBuf>)>,
}

impl Roots {
    /// A library with only its own folder.
    pub fn single(root: &Path) -> Roots {
        Roots {
            main: std::path::absolute(root).unwrap_or_else(|_| root.to_owned()),
            extra: Vec::new(),
        }
    }

    /// The folders of the library at `root` with this configuration.
    pub fn of(root: &Path, config: &LibraryConfig) -> Roots {
        let mut roots = Roots::single(root);
        if !config.folders.is_empty() {
            let known = load().libraries.remove(&config.id).unwrap_or_default();
            roots.extra = config
                .folders
                .iter()
                .map(|f| (format!("{}:", f.name), known.folders.get(&f.name).cloned()))
                .collect();
        }
        roots
    }

    /// The library folder (with `.archivist/`), absolute.
    pub fn main(&self) -> &Path {
        &self.main
    }

    /// The additional folders: prefix and place on this computer.
    pub fn extra(&self) -> impl Iterator<Item = (&str, Option<&Path>)> {
        self.extra
            .iter()
            .map(|(prefix, path)| (prefix.as_str(), path.as_deref()))
    }

    /// Where the folder of `path` is on this computer.
    pub(crate) fn base(&self, prefix: &str) -> io::Result<&Path> {
        if prefix.is_empty() {
            return Ok(&self.main);
        }
        self.extra
            .iter()
            .find(|(p, _)| p == prefix)
            .and_then(|(_, path)| path.as_deref())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "the folder “{}” is not set up on this computer",
                        prefix.trim_end_matches(':')
                    ),
                )
            })
    }

    /// The real path of a catalog path. Refuses paths that are not plain ones inside the
    /// library, and fails for a folder that is not set up on this computer.
    pub fn abs(&self, rel: &str) -> io::Result<PathBuf> {
        crate::filing::fsops::try_abs_path(self, rel)
    }

    /// The catalog path of `path`, a file or folder inside one of the library's folders,
    /// and `path` spelled from that folder (`None`: outside them, or one of them itself).
    pub(crate) fn locate(&self, path: &Path) -> Option<(String, PathBuf)> {
        use unicode_normalization::UnicodeNormalization;
        let extra = self
            .extra
            .iter()
            .filter_map(|(p, at)| Some((p.as_str(), at.as_deref()?)));
        std::iter::once(("", self.main()))
            .chain(extra)
            .find_map(|(prefix, root)| {
                let real_root;
                let rest = match path.strip_prefix(root) {
                    Ok(rest) => rest,
                    // Watchers may report the real place of a folder reached through a link.
                    Err(_) => {
                        real_root = fs::canonicalize(root).ok()?;
                        path.strip_prefix(&real_root).ok()?
                    }
                };
                let parts: Option<Vec<&str>> = rest.iter().map(|c| c.to_str()).collect();
                let inside: String = parts?.join("/").nfc().collect();
                (!inside.is_empty()).then(|| (join(prefix, &inside), root.join(rest)))
            })
    }

    /// The folder of the library that holds the catalog path `rel`, on this computer.
    pub fn folder_of(&self, rel: &str) -> io::Result<&Path> {
        self.base(split(rel).0)
    }

    /// Whether the folder that holds the catalog path `rel` is there.
    pub fn available(&self, rel: &str) -> bool {
        self.base(split(rel).0).is_ok_and(is_there)
    }
}

/// An additional folder that can be used: it is there, and did not become a library itself.
fn is_there(path: &Path) -> bool {
    path.is_dir()
}

/// `library-folders.json`: where the additional folders are on this computer.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    libraries: BTreeMap<String, Known>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Known {
    /// The library folder, to say whose a folder is.
    #[serde(default)]
    root: PathBuf,
    #[serde(default)]
    folders: BTreeMap<String, PathBuf>,
}

const STORE_FILE: &str = "library-folders.json";

fn store_path() -> Option<PathBuf> {
    Some(crate::home::local_dir()?.join(STORE_FILE))
}

fn load() -> Store {
    let Some(path) = store_path() else {
        return Store::default();
    };
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
            tracing::warn!(%e, "{STORE_FILE} is not readable; folders must be located again");
            Store::default()
        }),
        Err(_) => Store::default(),
    }
}

fn store_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Remember (or forget, `None`) where folder `name` of `library` is.
fn remember(library: &Library, name: &str, path: Option<&Path>) -> Result<()> {
    let file = store_path()
        .ok_or_else(|| Error::Conflict("this computer has no settings folder".into()))?;
    let _guard = store_lock();
    let mut store = load();
    let known = store
        .libraries
        .entry(library.config().id.clone())
        .or_default();
    known.root = library.roots().main().to_owned();
    match path {
        Some(path) => {
            known.folders.insert(name.to_owned(), path.to_owned());
        }
        None => {
            known.folders.remove(name);
        }
    }
    store.libraries.retain(|_, k| !k.folders.is_empty());
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(&store).expect("folders serialize");
    library::write_atomic(&file, text.as_bytes())
}

/// The library whose additional folder `path` is, contains or lies in, if any still has it:
/// its folder. For refusing the same files in two libraries.
pub fn owner_of(path: &Path) -> Option<PathBuf> {
    let path = real(path);
    load().libraries.into_iter().find_map(|(id, known)| {
        let config = library::read_config(&known.root).ok()?;
        let held = config.id == id
            && known.folders.iter().any(|(name, folder)| {
                config.folders.iter().any(|f| f.name == *name) && overlap(&path, &real(folder))
            });
        held.then_some(known.root)
    })
}

/// `path` with links resolved, as far as it exists.
fn real(path: &Path) -> PathBuf {
    fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_owned())
}

/// Whether one of the folders is or contains the other.
fn overlap(a: &Path, b: &Path) -> bool {
    let key = |p: &Path| -> Vec<String> {
        p.components()
            .map(|c| {
                let c = c.as_os_str().to_string_lossy();
                if cfg!(any(windows, target_os = "macos")) {
                    c.to_lowercase()
                } else {
                    c.into_owned()
                }
            })
            .collect()
    };
    let (a, b) = (key(a), key(b));
    let n = a.len().min(b.len());
    a[..n] == b[..n]
}

/// A name for the folder at `path` that `taken` (lowercase) doesn't have yet.
fn name_for(path: &Path, taken: &[String]) -> String {
    let raw = path.file_name().map_or_else(
        || {
            // A whole drive: `E:\`.
            let text = path.to_string_lossy();
            let letter: String = text.chars().filter(|c| c.is_alphanumeric()).collect();
            format!("Drive {letter}")
        },
        |n| n.to_string_lossy().into_owned(),
    );
    let clean: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || r#"/\:"#.contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let clean = clean.trim().trim_matches('.').trim();
    // One letter and a colon would read as a drive.
    let base = if clean.chars().count() < 2 {
        format!("Folder {clean}").trim().to_owned()
    } else {
        clean.to_owned()
    };
    let mut name = base.clone();
    let mut n = 2;
    while taken.contains(&name.to_lowercase()) {
        name = format!("{base} {n}");
        n += 1;
    }
    name
}

/// Folder names a `library.toml` may hold: one plain name of at least two characters.
pub(crate) fn valid_name(name: &str) -> bool {
    name.trim() == name
        && name.chars().count() >= 2
        && !name.chars().any(|c| c.is_control() || r#"/\:"#.contains(c))
        && !name.starts_with('.')
}

impl Library {
    /// The additional folders, with their state on this computer.
    pub fn folders(&self) -> Result<Vec<LibraryFolder>> {
        folders_at(self.catalog(), self.config(), self.roots())
    }

    /// Add the folder `path` to this library; returns its name. Its files come in with the
    /// next scan. Refused for a folder that overlaps one the library has already, or that
    /// belongs to another library.
    pub fn folder_add(&mut self, path: &Path) -> Result<String> {
        self.ensure_no_pending_organize()?;
        let path = self.check_folder(path, None)?;
        let mut taken: Vec<String> = self
            .config()
            .folders
            .iter()
            .map(|f| f.name.to_lowercase())
            .collect();
        // Two folders called "Movies" would be hard to tell apart in the app.
        if let Some(main) = self.roots().main().file_name() {
            taken.push(main.to_string_lossy().to_lowercase());
        }
        let name = name_for(&path, &taken);
        // Where it is first: without the entry in library.toml it means nothing.
        remember(self, &name, Some(&path))?;
        let mut config = self.config().clone();
        config.folders.push(FolderConfig {
            name: name.clone(),
            path: path.to_string_lossy().into_owned(),
        });
        if let Err(e) = self.save_config(config) {
            let _ = remember(self, &name, None);
            return Err(e);
        }
        Ok(name)
    }

    /// Say where the additional folder `name` is on this computer (it moved, its drive has
    /// another letter, or the library was opened on another computer).
    pub fn folder_locate(&mut self, name: &str, path: &Path) -> Result<()> {
        self.ensure_no_pending_organize()?;
        self.require_folder(name)?;
        let path = self.check_folder(path, Some(name))?;
        remember(self, name, Some(&path))?;
        self.refresh_roots();
        Ok(())
    }

    /// Take the additional folder `name` out of the library: its files are forgotten (with
    /// the items that have no other file), and stay where they are on disk.
    pub fn folder_remove(&mut self, name: &str) -> Result<ForgetReport> {
        self.ensure_no_pending_organize()?;
        self.require_folder(name)?;
        let mut config = self.config().clone();
        config.folders.retain(|f| f.name != name);
        let prefix = format!("{name}:");
        config
            .organize
            .folders
            .retain(|f| split(&f.path).0 != prefix);
        self.save_config(config)?;
        if let Err(e) = remember(self, name, None) {
            tracing::warn!(%e, "could not forget where a folder was");
        }
        self.catalog_mut().forget_folder(&prefix)
    }

    fn require_folder(&self, name: &str) -> Result<()> {
        if self.config().folders.iter().any(|f| f.name == name) {
            Ok(())
        } else {
            Err(Error::Conflict(format!(
                "this library has no folder called '{name}'"
            )))
        }
    }

    /// Whether `path` can be an additional folder (`except`: the one being located again).
    fn check_folder(&self, path: &Path, except: Option<&str>) -> Result<PathBuf> {
        if !path.is_dir() {
            return Err(Error::NotDirectory(path.to_owned()));
        }
        let path = std::path::absolute(path)?;
        let target = real(&path);
        let refuse = |why: String| Err(Error::Conflict(why));
        if overlap(&target, &real(self.roots().main())) {
            return refuse(if target.starts_with(real(self.roots().main())) {
                "this folder is in the library already: everything in the library folder is part of it"
                    .into()
            } else {
                "this folder contains the library folder: choose one beside it, or on another drive"
                    .into()
            });
        }
        for (prefix, other) in self.roots().extra() {
            let name = prefix.trim_end_matches(':');
            if Some(name) != except && other.is_some_and(|o| overlap(&target, &real(o))) {
                return refuse(format!(
                    "this folder overlaps “{name}”, which is part of this library already"
                ));
            }
        }
        if let Some(other) = Library::find(&path) {
            return refuse(format!(
                "this folder belongs to the library at {}",
                other.display()
            ));
        }
        let own = real(self.roots().main());
        if let Some(other) = owner_of(&path).filter(|o| real(o) != own) {
            return refuse(format!(
                "this folder is part of the library at {}",
                other.display()
            ));
        }
        Ok(path)
    }
}

/// [`Library::folders`] from a catalog connection.
pub fn folders_at(
    catalog: &crate::Catalog,
    config: &LibraryConfig,
    roots: &Roots,
) -> Result<Vec<LibraryFolder>> {
    config
        .folders
        .iter()
        .map(|f| {
            let prefix = format!("{}:", f.name);
            let path = roots.base(&prefix).ok().map(Path::to_owned);
            Ok(LibraryFolder {
                name: f.name.clone(),
                available: path.as_deref().is_some_and(is_there),
                path,
                hint: f.path.clone(),
                items: crate::bulk::items_under(catalog.conn(), &prefix)?.len() as u64,
            })
        })
        .collect()
}

/// Whether the folder at `path` is a library of its own (it was made one after it had been
/// added here): scans leave it alone.
pub(crate) fn is_library(path: &Path) -> bool {
    path.join(META_DIR).is_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_name_their_folder() {
        assert_eq!(split("Movies 2:/Heat/a.mkv"), ("Movies 2:", "Heat/a.mkv"));
        assert_eq!(split("Movies 2:"), ("Movies 2:", ""));
        assert_eq!(split("Heat/a.mkv"), ("", "Heat/a.mkv"));
        assert_eq!(split("a: b/c.mkv"), ("", "a: b/c.mkv"));
        assert_eq!(join("Movies 2:", "Heat"), "Movies 2:/Heat");
        assert_eq!(join("", "Heat"), "Heat");
        assert_eq!(join("Movies 2:", ""), "Movies 2:");
    }

    #[test]
    fn names_are_plain_and_unique() {
        let taken = ["movies".to_owned(), "movies 2".to_owned()];
        assert_eq!(name_for(Path::new("/x/Movies"), &taken), "Movies 3");
        assert_eq!(name_for(Path::new("/x/Films"), &taken), "Films");
        assert_eq!(name_for(Path::new("/x/A"), &[]), "Folder A");
        assert!(name_for(Path::new("/"), &[]).starts_with("Drive"));
        assert!(valid_name("Movies 2") && !valid_name("E") && !valid_name("a/b"));
    }

    #[test]
    fn folders_overlap_when_one_holds_the_other() {
        let p = |s: &str| PathBuf::from(s);
        assert!(overlap(&p("/a/b"), &p("/a")) && overlap(&p("/a"), &p("/a")));
        assert!(!overlap(&p("/a/bc"), &p("/a/b")));
    }
}
