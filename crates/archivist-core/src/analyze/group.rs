//! Grouping files into items. A scan makes one item per blob; analysis joins:
//!
//! - **TTRPG products** (`schema.item = "product"`): every file under a *product
//!   folder* (a folder holding a PDF named like the folder, or a single PDF next to
//!   `Maps/`, `Handouts/`… subfolders), and files in one folder sharing a product stem
//!   (`Curse of Strahd.pdf` + `Curse of Strahd - Maps.zip`). The PDF is the `main`
//!   file, the rest are `extra`.
//! - **Alternative formats** (other presets): files in one folder with the same cleaned
//!   name but different extensions (`Saga v01.cbz` + `Saga v01.pdf`) → `alt-format`.
//!
//! Only items analysis may touch are joined (auto grouping, not assigned); joining
//! never splits, so re-running is idempotent.

use crate::{
    extract::parse_filename,
    hash::ContentHash,
    ontology::normalize::{normalize_name, normalize_text},
};
use std::collections::{BTreeMap, HashMap, HashSet};

/// A present blob, at its first path.
#[derive(Debug, Clone)]
pub(crate) struct FileRef {
    pub hash: ContentHash,
    pub path: String,
    /// Analysis may move this blob to another item.
    pub groupable: bool,
    /// The blob's item takes new files from analysis although it is decided (accepted
    /// or filed with `grouping = 'auto'`): late additions to a product (review C9).
    pub attachable: bool,
}

/// Blobs that belong to one item: `members[0]` is the main file.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Group {
    /// `(index into files, role)`.
    pub members: Vec<(usize, &'static str)>,
}

/// Folder contents of the whole library (present files).
#[derive(Debug, Default)]
pub(crate) struct DirIndex {
    /// dir → file names directly inside.
    files: HashMap<String, Vec<String>>,
    /// dir → names of direct subfolders.
    subdirs: HashMap<String, HashSet<String>>,
    /// Cache of product-folder decisions: dir → main file name.
    product: std::cell::RefCell<HashMap<String, Option<String>>>,
    /// Cache of [`DirIndex::gatherable`] per folder (review C33: it was computed
    /// again for every file of a folder).
    gatherable: std::cell::RefCell<HashMap<String, bool>>,
}

/// Subfolder names that mark their parent as a product folder.
const EXTRA_DIRS: &[&str] = &[
    "maps",
    "map",
    "handouts",
    "handout",
    "tokens",
    "art",
    "artwork",
    "vtt",
    "extras",
    "extra",
    "bonus",
    "player maps",
    "gm maps",
    "dm maps",
    "images",
    "foundry",
    "roll20",
    "fantasy grounds",
    "assets",
    "printables",
    "print",
    "cards",
    "inserts",
    "sheets",
];

/// Words that may follow a product stem in the name of one of its extra files.
const EXTRA_WORDS: &[&str] = &[
    "maps",
    "map",
    "handouts",
    "handout",
    "tokens",
    "token",
    "art",
    "artwork",
    "errata",
    "cover",
    "covers",
    "bookmarks",
    "printer",
    "friendly",
    "print",
    "printable",
    "vtt",
    "foundry",
    "roll20",
    "fantasy",
    "grounds",
    "extras",
    "extra",
    "bonus",
    "appendix",
    "player",
    "players",
    "gm",
    "dm",
    "version",
    "hyperlinked",
    "bookmarked",
    "pack",
    "high",
    "res",
    "low",
    "color",
    "colour",
    "bw",
    "inserts",
    "cards",
    "spoiler",
    "free",
    "digital",
    "pages",
    "page",
    "battlemaps",
    "battlemap",
    "and",
    "for",
    "the",
    "of",
    "unlabeled",
    "labeled",
    "keyed",
    "unkeyed",
    "jpg",
    "png",
    "pdf",
    "images",
    "image",
];

/// Whether a file with stem `stem` is an extra of the product with stem `main`:
/// the main stem followed only by extra words or numbers.
fn is_extra_of(stem: &str, main: &str) -> bool {
    stem.strip_prefix(main)
        .and_then(|rest| rest.strip_prefix(' '))
        .is_some_and(|rest| {
            let words: Vec<&str> = rest.split(' ').collect();
            // Numbers alone do not make an extra ("Bestiary 2" is its own book).
            words.iter().any(|w| EXTRA_WORDS.contains(w))
                && words
                    .iter()
                    .all(|w| EXTRA_WORDS.contains(w) || w.chars().all(|c| c.is_ascii_digit()))
        })
}

pub(crate) fn is_main_type(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".pdf") || lower.ends_with(".epub")
}

fn split_path(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(i) => (&path[..i], &path[i + 1..]),
        None => ("", path),
    }
}

/// The normalized product stem of a file name (noise and extension removed).
pub(crate) fn stem_key(name: &str) -> String {
    normalize_name(&parse_filename(name).cleaned)
}

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

impl DirIndex {
    pub fn new<'a>(paths: impl IntoIterator<Item = &'a str>) -> DirIndex {
        let mut index = DirIndex::default();
        for path in paths {
            let (dir, name) = split_path(path);
            index
                .files
                .entry(dir.to_owned())
                .or_default()
                .push(name.to_owned());
            // Register each folder with its parent.
            let mut child = dir;
            while !child.is_empty() {
                let (parent, name) = split_path(child);
                let fresh = index
                    .subdirs
                    .entry(parent.to_owned())
                    .or_default()
                    .insert(name.to_owned());
                if !fresh {
                    break;
                }
                child = parent;
            }
        }
        index
    }

    /// If `dir` is a product folder, the name of its main file.
    fn product_main(&self, dir: &str, is_classifier: &dyn Fn(&str) -> bool) -> Option<String> {
        if let Some(cached) = self.product.borrow().get(dir) {
            return cached.clone();
        }
        let decided = self.decide_product(dir, is_classifier);
        self.product
            .borrow_mut()
            .insert(dir.to_owned(), decided.clone());
        decided
    }

    fn decide_product(&self, dir: &str, is_classifier: &dyn Fn(&str) -> bool) -> Option<String> {
        if dir.is_empty() {
            return None;
        }
        let (_, name) = split_path(dir);
        if is_classifier(name) {
            return None;
        }
        let folder = stem_key(name);
        if folder.is_empty() {
            return None;
        }
        let mains: Vec<&String> = self
            .files
            .get(dir)
            .map(|files| files.iter().filter(|f| is_main_type(f)).collect())
            .unwrap_or_default();
        let prefix = format!("{folder} ");
        // The file named exactly like the folder, else the shortest name extending it
        // ("Curse of Strahd.pdf" before "Curse of Strahd - Errata.pdf", review C9).
        let named = mains
            .iter()
            .filter(|file| {
                let stem = stem_key(file);
                stem == folder || stem.starts_with(&prefix)
            })
            .min_by_key(|file| (stem_key(file) != folder, stem_key(file).len()));
        if let Some(file) = named {
            // Every other document in the folder must be an extra of this one; a folder
            // holding several products ("Blades/" with a core book and a quickstart) is
            // a collection, not a product.
            let main_stem = stem_key(file);
            let all_extras = mains
                .iter()
                .filter(|other| *other != file)
                .all(|other| is_extra_of(&stem_key(other), &main_stem));
            if all_extras {
                return Some((*file).clone());
            }
            return None;
        }
        let has_extra_dir = self.subdirs.get(dir).is_some_and(|subs| {
            subs.iter()
                .any(|s| EXTRA_DIRS.contains(&normalize_text(s).as_str()))
        });
        if mains.len() == 1 && has_extra_dir {
            return Some(mains[0].clone());
        }
        None
    }

    /// The deepest product folder containing `path`, with its main file name. A
    /// product only gathers files directly inside it and in subfolders that are extras
    /// of it (`Maps/`, `Handouts/`, … or plain folders without documents of their own):
    /// a subfolder holding its own documents (`Adventures/Dead Planet.pdf`) or named
    /// like a classifier is a separate shelf, not part of the product.
    pub fn product_dir_of(
        &self,
        path: &str,
        is_classifier: &dyn Fn(&str) -> bool,
    ) -> Option<(String, String)> {
        let (mut dir, _) = split_path(path);
        loop {
            if let Some(main) = self.product_main(dir, is_classifier) {
                return Some((dir.to_owned(), main));
            }
            if dir.is_empty() || !self.gatherable(dir, is_classifier) {
                return None;
            }
            dir = split_path(dir).0;
        }
    }

    /// Whether a product folder above `dir` may gather the files in `dir`.
    fn gatherable(&self, dir: &str, is_classifier: &dyn Fn(&str) -> bool) -> bool {
        if let Some(&cached) = self.gatherable.borrow().get(dir) {
            return cached;
        }
        let decided = self.decide_gatherable(dir, is_classifier);
        self.gatherable.borrow_mut().insert(dir.to_owned(), decided);
        decided
    }

    fn decide_gatherable(&self, dir: &str, is_classifier: &dyn Fn(&str) -> bool) -> bool {
        let (_, name) = split_path(dir);
        if EXTRA_DIRS.contains(&normalize_text(name).as_str()) {
            return true;
        }
        let has_documents = self
            .files
            .get(dir)
            .is_some_and(|files| files.iter().any(|f| is_main_type(f)));
        !has_documents && !is_classifier(name)
    }
}

/// Plan item groups over `files` (all present blobs).
pub(crate) fn plan(
    files: &[FileRef],
    dirs: &DirIndex,
    products: bool,
    is_classifier: &dyn Fn(&str) -> bool,
) -> Vec<Group> {
    let mut groups = Vec::new();
    let mut grouped: HashSet<usize> = HashSet::new();

    if products {
        // 1. Product folders.
        let mut by_product: BTreeMap<String, (String, Vec<usize>)> = BTreeMap::new();
        for (i, file) in files.iter().enumerate() {
            if let Some((dir, main)) = dirs.product_dir_of(&file.path, is_classifier) {
                by_product
                    .entry(dir)
                    .or_insert_with(|| (main, Vec::new()))
                    .1
                    .push(i);
            }
        }
        for (dir, (main, members)) in by_product {
            let main_path = format!("{dir}/{main}");
            let Some(&main_index) = members.iter().find(|&&i| files[i].path == main_path) else {
                continue;
            };
            let mut group = vec![(main_index, "main")];
            group.extend(
                members
                    .iter()
                    .filter(|&&i| i != main_index)
                    .map(|&i| (i, "extra")),
            );
            grouped.extend(members);
            if group.len() > 1 {
                groups.push(Group { members: group });
            }
        }

        // 2. Shared product stems within one folder.
        let mut by_dir: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (i, file) in files.iter().enumerate() {
            if !grouped.contains(&i) {
                by_dir.entry(split_path(&file.path).0).or_default().push(i);
            }
        }
        for indexes in by_dir.values() {
            let keyed: Vec<(usize, String, bool)> = indexes
                .iter()
                .map(|&i| {
                    let name = split_path(&files[i].path).1;
                    (i, stem_key(name), is_main_type(name))
                })
                .collect();
            // Each file's direct owner; chains (`Big Book Maps Player.png` → `Big Book
            // Maps.pdf` → `Big Book.pdf`) are resolved to their final owner below, so
            // every file joins the surviving item once (review C18).
            let mut owner: HashMap<usize, usize> = HashMap::new();
            for (i, stem, main_type) in &keyed {
                // The longest main-type stem this file extends.
                let parent = keyed
                    .iter()
                    .filter(|(j, s, m)| *m && j != i && s.split(' ').count() >= 2)
                    .filter(|(_, s, _)| {
                        if stem == s {
                            return !main_type;
                        }
                        if !main_type {
                            return stem.starts_with(&format!("{s} "));
                        }
                        is_extra_of(stem, s)
                    })
                    .max_by_key(|(_, s, _)| s.len());
                if let Some((j, ..)) = parent {
                    owner.insert(*i, *j);
                }
            }
            let root = |mut i: usize| {
                // Owners have strictly shorter (or, for non-documents, equal) stems, so
                // chains end; the bound is only a guard.
                for _ in 0..=keyed.len() {
                    match owner.get(&i) {
                        Some(&j) => i = j,
                        None => break,
                    }
                }
                i
            };
            let mut members: BTreeMap<usize, Vec<(usize, &'static str)>> = BTreeMap::new();
            for &i in owner.keys() {
                members.entry(root(i)).or_default().push((i, "extra"));
            }
            for (main, mut extras) in members {
                extras.sort_unstable();
                let mut group = vec![(main, "main")];
                group.extend(extras);
                grouped.extend(group.iter().map(|(i, _)| *i));
                groups.push(Group { members: group });
            }
        }
    } else {
        // Alternative formats: same folder, same cleaned name, different extension.
        // The volume, issue and year must agree too (or be absent on both): the
        // cleaned name drops bracketed years, and `Batman 001 (2011)` is not
        // `Batman 001 (2016)` (review C20).
        let mut by_key: BTreeMap<AltKey, Vec<usize>> = BTreeMap::new();
        for (i, file) in files.iter().enumerate() {
            let (dir, name) = split_path(&file.path);
            let parsed = parse_filename(name);
            let key = normalize_name(&parsed.cleaned);
            if !key.is_empty() {
                by_key
                    .entry((
                        dir.to_owned(),
                        key,
                        parsed.volume,
                        parsed.issue,
                        parsed.year,
                    ))
                    .or_default()
                    .push(i);
            }
        }
        for mut members in by_key.into_values() {
            if members.len() < 2 {
                continue;
            }
            let exts: HashSet<String> =
                members.iter().map(|&i| extension(&files[i].path)).collect();
            if exts.len() < members.len() {
                continue; // same extension twice: different files, not formats
            }
            members.sort_by_key(|&i| format_rank(&extension(&files[i].path)));
            let mut group = vec![(members[0], "main")];
            group.extend(members[1..].iter().map(|&i| (i, "alt-format")));
            groups.push(Group { members: group });
        }
    }
    groups
}

/// What alternative formats of one item share: folder, cleaned name, volume, issue
/// and year.
type AltKey = (String, String, Option<u32>, Option<String>, Option<u16>);

/// Preferred main format, best first.
fn format_rank(ext: &str) -> usize {
    ["cbz", "epub", "cbr", "cb7", "pdf", "mobi", "azw3"]
        .iter()
        .position(|e| *e == ext)
        .unwrap_or(99)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(paths: &[&str]) -> Vec<FileRef> {
        paths
            .iter()
            .enumerate()
            .map(|(i, p)| FileRef {
                hash: ContentHash([u8::try_from(i).unwrap(); 32]),
                path: (*p).to_owned(),
                groupable: true,
                attachable: false,
            })
            .collect()
    }

    fn names(files: &[FileRef], groups: &[Group]) -> Vec<Vec<(String, &'static str)>> {
        groups
            .iter()
            .map(|g| {
                g.members
                    .iter()
                    .map(|(i, role)| (files[*i].path.clone(), *role))
                    .collect()
            })
            .collect()
    }

    fn no_classifier(name: &str) -> bool {
        matches!(name, "D&D 5e" | "Adventures")
    }

    #[test]
    fn product_folders_and_stems() {
        let f = files(&[
            "D&D 5e/Adventures/Curse of Strahd/Curse of Strahd.pdf",
            "D&D 5e/Adventures/Curse of Strahd/Maps/castle.jpg",
            "D&D 5e/Adventures/Curse of Strahd/Maps/village.jpg",
            "D&D 5e/Adventures/Tomb of Annihilation.pdf",
            "D&D 5e/Adventures/Tomb of Annihilation - Maps.zip",
            "D&D 5e/Adventures/Tomb of Annihilation - Player Handouts.pdf",
            "D&D 5e/Adventures/Tomb of Annihilation - Sequel Adventure.pdf",
            "D&D 5e/D&D 5e - Player's Handbook.pdf",
            "Blades/Blades in the Dark.pdf",
            "Blades/Blades in the Dark - Quickstart.pdf",
            "Mothership/Dead Planet/Dead_Planet.pdf",
            "Mothership/Dead Planet/Handouts/h1.png",
        ]);
        let dirs = DirIndex::new(f.iter().map(|f| f.path.as_str()));
        let groups = plan(&f, &dirs, true, &no_classifier);
        let got = names(&f, &groups);
        assert!(got.contains(&vec![
            (
                "D&D 5e/Adventures/Curse of Strahd/Curse of Strahd.pdf".into(),
                "main"
            ),
            (
                "D&D 5e/Adventures/Curse of Strahd/Maps/castle.jpg".into(),
                "extra"
            ),
            (
                "D&D 5e/Adventures/Curse of Strahd/Maps/village.jpg".into(),
                "extra"
            ),
        ]));
        assert!(got.contains(&vec![
            ("D&D 5e/Adventures/Tomb of Annihilation.pdf".into(), "main"),
            (
                "D&D 5e/Adventures/Tomb of Annihilation - Maps.zip".into(),
                "extra"
            ),
            (
                "D&D 5e/Adventures/Tomb of Annihilation - Player Handouts.pdf".into(),
                "extra"
            ),
        ]));
        assert!(got.contains(&vec![
            ("Mothership/Dead Planet/Dead_Planet.pdf".into(), "main"),
            ("Mothership/Dead Planet/Handouts/h1.png".into(), "extra"),
        ]));
        // A quickstart is its own product, and a classifier folder is not a product.
        assert_eq!(got.len(), 3, "{got:#?}");
    }

    #[test]
    fn products_do_not_swallow_subfolders_with_documents() {
        let f = files(&[
            "Frobnitz RPG/Frobnitz RPG.pdf",
            "Frobnitz RPG/Maps/World.png",
            "Frobnitz RPG/Adventures/Dead Planet.pdf",
            "Frobnitz RPG/Adventures/Gradient Descent.pdf",
            "Frobnitz RPG/Adventures/Art/cover.png",
        ]);
        let dirs = DirIndex::new(f.iter().map(|f| f.path.as_str()));
        let got = names(&f, &plan(&f, &dirs, true, &no_classifier));
        assert_eq!(
            got,
            vec![vec![
                ("Frobnitz RPG/Frobnitz RPG.pdf".into(), "main"),
                ("Frobnitz RPG/Maps/World.png".into(), "extra"),
            ]],
            "{got:#?}"
        );
    }

    #[test]
    fn alternative_formats() {
        let f = files(&[
            "Saga/Saga v01 (2012) (Digital).pdf",
            "Saga/Saga v01 (2012) (Digital) (Zone-Empire).cbz",
            "Saga/Saga v02.cbz",
            "Other/Saga v02.cbz",
        ]);
        let dirs = DirIndex::new(f.iter().map(|f| f.path.as_str()));
        let groups = plan(&f, &dirs, false, &|_| false);
        assert_eq!(
            names(&f, &groups),
            vec![vec![
                (
                    "Saga/Saga v01 (2012) (Digital) (Zone-Empire).cbz".to_owned(),
                    "main"
                ),
                (
                    "Saga/Saga v01 (2012) (Digital).pdf".to_owned(),
                    "alt-format"
                ),
            ]]
        );
    }
}
