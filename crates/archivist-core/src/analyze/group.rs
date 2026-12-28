//! Grouping files into items. A scan makes one item per blob; analysis joins:
//!
//! - **TTRPG products** (`schema.item = "product"`): every file under a *product
//!   folder* (a folder holding a PDF named like the folder, or a single PDF next to
//!   `Maps/`, `Handouts/`… subfolders), and files in one folder sharing a product stem
//!   (`Curse of Strahd.pdf` + `Curse of Strahd - Maps.zip`). The PDF is the `main`
//!   file, the rest are `extra`.
//! - **Alternative formats** (other presets): files in one folder with the same cleaned
//!   name but different extensions (`Saga v01.cbz` + `Saga v01.pdf`) → `alt-format`.
//! - **Folders of images** (every preset, after the rules above): the images no other
//!   group took are gathered per direct folder; two or more in one folder make one
//!   item. The image named like a cover (`cover`, `folder`, `front`) is the `main`
//!   file, else the first in natural order; the others are `page`s.
//!
//! Only items analysis may touch are joined (auto grouping, not assigned); joining
//! never splits, so re-running is idempotent.

use crate::{
    catalog::natural_sort_key,
    extract::parse_filename,
    hash::ContentHash,
    ontology::normalize::{normalize_name, normalize_text},
    thumbs::cover::is_image_name,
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
    /// The item the blob belongs to now.
    pub item: Option<i64>,
}

/// Blobs that belong to one item: `members[0]` is the main file.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Group {
    /// `(index into files, role)`.
    pub members: Vec<(usize, &'static str)>,
    /// The member whose item takes the others, when it is not the main file's: a
    /// folder of images that is one item already keeps that item (and a decided one
    /// takes late images), whichever image is its main file now.
    pub anchor: Option<usize>,
    /// A folder of images: the item is named after its folder.
    pub images: bool,
    /// A part of a product (a map, tokens, a handout): the product's main file. The
    /// group is an item of its own, linked to the product's item, never joined into it.
    pub part_of: Option<usize>,
    /// Its files are in an item with another movie or episode: they get their own.
    pub take_out: bool,
}

impl Group {
    pub(super) fn of(members: Vec<(usize, &'static str)>) -> Group {
        Group {
            members,
            anchor: None,
            images: false,
            part_of: None,
            take_out: false,
        }
    }

    /// A part of the product whose main file is `product`.
    fn part(members: Vec<(usize, &'static str)>, product: usize) -> Group {
        Group {
            part_of: Some(product),
            ..Group::of(members)
        }
    }
}

/// Item types whose files are parts of a product rather than the product itself.
const PART_TYPES: &[&str] = &["Map", "Token", "Handout"];

/// Whether the file at `rel` (relative to its product folder, or a bare file name) is a
/// part of the product: under `Maps/`, `Tokens/`, `Handouts/`, or named as one.
pub(crate) fn is_part(rel: &str) -> bool {
    crate::extract::type_hint(rel).is_some_and(|t| PART_TYPES.contains(&t))
}

/// Role of the images of a folder item other than its main one.
pub(crate) const PAGE: &str = crate::catalog::PAGE_ROLE;

/// Words that make an image the cover of its folder (`cover.jpg`, `00 - Front.png`,
/// `folder.jpg`, `cover2.jpg`).
const COVER_WORDS: &[&str] = &["cover", "folder", "front"];

/// Whether the image file `name` says it is its folder's cover.
pub(crate) fn is_cover_image(name: &str) -> bool {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    stem.split(|c: char| !c.is_alphanumeric()).any(|word| {
        let word = word.to_lowercase();
        COVER_WORDS.iter().any(|cover| {
            word.strip_prefix(cover)
                .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit()))
        })
    })
}

/// The title of an item that is a folder of images: the folder's name with `_` and
/// `.` as spaces (like a file name's title, but nothing is an extension).
pub(crate) fn folder_title(dir: &str) -> String {
    let (parent, name) = split_path(dir);
    // `Curse of Strahd/Maps` is "Curse of Strahd Maps": "Maps" alone says little.
    if !parent.is_empty() && EXTRA_DIRS.contains(&normalize_text(name).as_str()) {
        return format!("{} {}", folder_title(parent), folder_title(name));
    }
    let cleaned = name
        .replace(['_', '.'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        name.to_owned()
    } else {
        cleaned
    }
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
    // Pictures that are parts of a product (in its `Maps/`), with the product's main file.
    let mut part_images: BTreeMap<usize, usize> = BTreeMap::new();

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
            let prefix = format!("{dir}/");
            let rel = |i: usize| {
                files[i]
                    .path
                    .strip_prefix(&prefix)
                    .unwrap_or(&files[i].path)
            };
            // Maps, tokens and handouts are items of their own, parts of the product:
            // a document alone, pictures per folder (below).
            let (parts, own): (Vec<usize>, Vec<usize>) = members
                .iter()
                .copied()
                .filter(|&i| i != main_index)
                .partition(|&i| is_part(rel(i)));
            for i in parts {
                grouped.insert(i);
                if is_image_name(split_path(&files[i].path).1) {
                    part_images.insert(i, main_index);
                } else {
                    groups.push(Group::part(vec![(i, "main")], main_index));
                }
            }
            let mut group = vec![(main_index, "main")];
            group.extend(own.iter().map(|&i| (i, "extra")));
            grouped.insert(main_index);
            grouped.extend(own);
            if group.len() > 1 {
                groups.push(Group::of(group));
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
                // `Curse of Strahd - Maps.pdf` is a part of `Curse of Strahd.pdf`.
                if is_part(split_path(&files[i].path).1) {
                    grouped.insert(i);
                    groups.push(Group::part(vec![(i, "main")], root(i)));
                    continue;
                }
                members.entry(root(i)).or_default().push((i, "extra"));
            }
            for (main, mut extras) in members {
                extras.sort_unstable();
                let mut group = vec![(main, "main")];
                group.extend(extras);
                grouped.extend(group.iter().map(|(i, _)| *i));
                groups.push(Group::of(group));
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
            grouped.extend(group.iter().map(|(i, _)| *i));
            groups.push(Group::of(group));
        }
    }
    // Parts that are pictures: gathered per folder like any pictures, each folder (or a
    // lone picture) an item linked to its product.
    let claimed: HashSet<usize> = grouped
        .iter()
        .copied()
        .filter(|i| !part_images.contains_key(i))
        .collect();
    for mut group in gather_images(files, &claimed) {
        group.part_of = group
            .members
            .iter()
            .find_map(|(i, _)| part_images.get(i).copied());
        for (i, _) in &group.members {
            part_images.remove(i);
        }
        groups.push(group);
    }
    for (image, main) in part_images {
        groups.push(Group::part(vec![(image, "main")], main));
    }
    attach_lone_images(files, &mut groups);
    groups
}

/// A single image next to exactly one other file (`cover.jpg` beside a Calibre book's
/// EPUB, `folder.jpg` beside the one CBZ of a folder) joins that file's item as an
/// `extra` instead of being an item of its own. With several other files in the folder
/// it is not clear whose it is, so it stays alone.
fn attach_lone_images(files: &[FileRef], groups: &mut Vec<Group>) {
    let grouped: HashSet<usize> = groups
        .iter()
        .flat_map(|g| g.members.iter().map(|(i, _)| *i))
        .collect();
    let mut by_dir: BTreeMap<&str, (Vec<usize>, Vec<usize>)> = BTreeMap::new();
    for (i, file) in files.iter().enumerate() {
        let (dir, name) = split_path(&file.path);
        if dir.is_empty() || name.starts_with('.') {
            continue;
        }
        let entry = by_dir.entry(dir).or_default();
        if is_image_name(name) {
            if !grouped.contains(&i) {
                entry.0.push(i);
            }
        } else {
            entry.1.push(i);
        }
    }
    for (images, others) in by_dir.into_values() {
        let ([image], [other]) = (images.as_slice(), others.as_slice()) else {
            continue;
        };
        let (image, other) = (*image, *other);
        if !files[image].groupable {
            continue;
        }
        match groups
            .iter_mut()
            .find(|g| g.members.iter().any(|(i, _)| *i == other))
        {
            Some(group) => group.members.push((image, "extra")),
            None => groups.push(Group::of(vec![(other, "main"), (image, "extra")])),
        }
    }
}

/// Folders of images: the images not in `claimed` (taken by a product, a shared
/// stem or alternative formats), per direct folder; two or more make one item. Images
/// right in the library folder are left alone (that folder is the library, not an
/// item), and so is an image whose item is decided or grouped by hand unless that
/// item holds other images of the folder too (it is the folder's item then).
fn gather_images(files: &[FileRef], claimed: &HashSet<usize>) -> Vec<Group> {
    let mut by_dir: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, file) in files.iter().enumerate() {
        if claimed.contains(&i) {
            continue;
        }
        let (dir, name) = split_path(&file.path);
        if !dir.is_empty() && !name.starts_with('.') && is_image_name(name) {
            by_dir.entry(dir).or_default().push(i);
        }
    }
    let name = |i: usize| split_path(&files[i].path).1;
    let mut groups = Vec::new();
    for mut images in by_dir.into_values() {
        let mut per_item: HashMap<i64, usize> = HashMap::new();
        for &i in &images {
            if let Some(item) = files[i].item {
                *per_item.entry(item).or_default() += 1;
            }
        }
        let shared = |i: usize| files[i].item.is_some_and(|item| per_item[&item] >= 2);
        images.retain(|&i| files[i].groupable || shared(i));
        if images.len() < 2 {
            continue;
        }
        images.sort_by_cached_key(|&i| (natural_sort_key(name(i)), name(i).to_owned()));
        let main = images
            .iter()
            .copied()
            .find(|&i| is_cover_image(name(i)))
            .unwrap_or(images[0]);
        // The item that already holds several of these images keeps them: a decided
        // one first (it takes the others as late files), else the one holding most.
        let anchor = images
            .iter()
            .copied()
            .filter(|&i| shared(i))
            .min_by_key(|&i| {
                let item = files[i].item.unwrap_or_default();
                (files[i].groupable, std::cmp::Reverse(per_item[&item]), item)
            });
        let mut members = vec![(main, "main")];
        members.extend(images.iter().filter(|&&i| i != main).map(|&i| (i, PAGE)));
        groups.push(Group {
            members,
            anchor: anchor.filter(|&a| files[a].item != files[main].item),
            images: true,
            part_of: None,
            take_out: false,
        });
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
                item: Some(i64::try_from(i).unwrap()),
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
        // Maps, tokens and handouts are items of their own, parts of their product:
        // pictures per folder, documents alone. Nothing else joins these products.
        let part = |first: &str| -> Option<String> {
            groups
                .iter()
                .find(|g| f[g.members[0].0].path == first)
                .and_then(|g| g.part_of)
                .map(|i| f[i].path.clone())
        };
        assert!(got.contains(&owned(&[
            ("D&D 5e/Adventures/Curse of Strahd/Maps/castle.jpg", "main"),
            ("D&D 5e/Adventures/Curse of Strahd/Maps/village.jpg", PAGE),
        ])));
        assert_eq!(
            part("D&D 5e/Adventures/Curse of Strahd/Maps/castle.jpg").as_deref(),
            Some("D&D 5e/Adventures/Curse of Strahd/Curse of Strahd.pdf")
        );
        for doc in [
            "D&D 5e/Adventures/Tomb of Annihilation - Maps.zip",
            "D&D 5e/Adventures/Tomb of Annihilation - Player Handouts.pdf",
        ] {
            assert!(got.contains(&owned(&[(doc, "main")])), "{doc}: {got:#?}");
            assert_eq!(
                part(doc).as_deref(),
                Some("D&D 5e/Adventures/Tomb of Annihilation.pdf")
            );
        }
        assert_eq!(
            part("Mothership/Dead Planet/Handouts/h1.png").as_deref(),
            Some("Mothership/Dead Planet/Dead_Planet.pdf")
        );
        // A quickstart is its own product, and a classifier folder is not a product.
        assert_eq!(got.len(), 4, "{got:#?}");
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
        // Only the map is gathered (as a part); the adventures stay their own items.
        assert_eq!(
            got,
            vec![owned(&[("Frobnitz RPG/Maps/World.png", "main")])],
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

    fn images(paths: &[&str], products: bool) -> Vec<Vec<(String, &'static str)>> {
        let f = files(paths);
        let dirs = DirIndex::new(f.iter().map(|f| f.path.as_str()));
        names(&f, &plan(&f, &dirs, products, &no_classifier))
    }

    fn owned(group: &[(&str, &'static str)]) -> Vec<(String, &'static str)> {
        group.iter().map(|(p, r)| ((*p).to_owned(), *r)).collect()
    }

    #[test]
    fn a_folder_of_pages_is_one_item_in_natural_order() {
        let got = images(
            &[
                "Comics/Saga v01/page10.jpg",
                "Comics/Saga v01/page2.png",
                "Comics/Saga v01/page1.jpeg",
                "Comics/Saga v01/notes.txt",
            ],
            false,
        );
        assert_eq!(
            got,
            vec![owned(&[
                ("Comics/Saga v01/page1.jpeg", "main"),
                ("Comics/Saga v01/page2.png", PAGE),
                ("Comics/Saga v01/page10.jpg", PAGE),
            ])]
        );
    }

    #[test]
    fn images_next_to_other_files_form_their_own_item() {
        let got = images(
            &["X/Saga 001.cbz", "X/b.gif", "X/a.webp", "X/Saga 001.pdf"],
            false,
        );
        assert_eq!(
            got,
            vec![
                owned(&[("X/Saga 001.cbz", "main"), ("X/Saga 001.pdf", "alt-format")]),
                owned(&[("X/a.webp", "main"), ("X/b.gif", PAGE)]),
            ]
        );
    }

    #[test]
    fn single_images_root_images_and_claimed_images_stay_alone() {
        // One image in its folder, images right in the library folder, and an image
        // that is another format of a comic.
        let got = images(
            &[
                "Maps/world.png",
                "a.jpg",
                "b.jpg",
                "Saga/Saga v01.cbz",
                "Saga/Saga v01.jpg",
                "Saga/poster.jpg",
            ],
            false,
        );
        // The poster is the only other image beside the one comic, so it joins it.
        assert_eq!(
            got,
            vec![owned(&[
                ("Saga/Saga v01.cbz", "main"),
                ("Saga/Saga v01.jpg", "alt-format"),
                ("Saga/poster.jpg", "extra"),
            ])]
        );
    }

    #[test]
    fn a_lone_image_joins_the_one_file_beside_it() {
        let got = images(
            &[
                // Calibre: the cover joins the book.
                "Frank Herbert/Dune (12)/Dune - Frank Herbert.epub",
                "Frank Herbert/Dune (12)/cover.jpg",
                // Several comics: whose folder.jpg it is is not clear.
                "Saga/Saga 001.cbz",
                "Saga/Saga 002.cbz",
                "Saga/folder.jpg",
                // One comic and its folder image.
                "Paper Girls/Paper Girls v01.cbz",
                "Paper Girls/folder.jpg",
            ],
            false,
        );
        assert_eq!(
            got,
            vec![
                owned(&[
                    ("Frank Herbert/Dune (12)/Dune - Frank Herbert.epub", "main"),
                    ("Frank Herbert/Dune (12)/cover.jpg", "extra"),
                ]),
                owned(&[
                    ("Paper Girls/Paper Girls v01.cbz", "main"),
                    ("Paper Girls/folder.jpg", "extra"),
                ]),
            ]
        );
    }

    #[test]
    fn subfolders_are_items_of_their_own() {
        let got = images(
            &[
                "Art/a.png",
                "Art/b.png",
                "Art/Sketches/c.png",
                "Art/Sketches/d.png",
                "Art/Sketches/Old/e.png",
            ],
            false,
        );
        assert_eq!(
            got,
            vec![
                owned(&[("Art/a.png", "main"), ("Art/b.png", PAGE)]),
                owned(&[("Art/Sketches/c.png", "main"), ("Art/Sketches/d.png", PAGE)]),
            ]
        );
    }

    #[test]
    fn an_image_named_cover_is_the_main_file() {
        let got = images(
            &["F/01.jpg", "F/02.jpg", "F/Cover.JPG", "F/back.jpg"],
            false,
        );
        assert_eq!(got[0][0], ("F/Cover.JPG".to_owned(), "main"));
        assert_eq!(got[0].len(), 4);
        for (name, cover) in [
            ("cover.jpg", true),
            ("00 - Front.png", true),
            ("folder.jpg", true),
            ("cover2.jpg", true),
            ("Saga_cover.jpg", true),
            ("Frontier.jpg", false),
            ("discovery.jpg", false),
            ("page01.jpg", false),
        ] {
            assert_eq!(is_cover_image(name), cover, "{name}");
        }
        assert_eq!(folder_title("A/Saga_v01.5"), "Saga v01 5");
        assert_eq!(folder_title("Moebius Art"), "Moebius Art");
    }

    #[test]
    fn product_folders_still_win_for_ttrpg() {
        let got = images(
            &[
                "Frobnitz RPG/Frobnitz RPG.pdf",
                "Frobnitz RPG/Maps/a.png",
                "Frobnitz RPG/Maps/b.png",
                "Loose Art/x.png",
                "Loose Art/y.png",
            ],
            true,
        );
        assert_eq!(
            got,
            vec![
                owned(&[
                    ("Frobnitz RPG/Maps/a.png", "main"),
                    ("Frobnitz RPG/Maps/b.png", PAGE)
                ]),
                owned(&[("Loose Art/x.png", "main"), ("Loose Art/y.png", PAGE)]),
            ]
        );
    }

    #[test]
    fn decided_items_keep_their_images() {
        // A decided single image stays alone; the rest of its folder is gathered.
        let mut f = files(&["F/1.jpg", "F/2.jpg", "F/3.jpg"]);
        f[0].groupable = false;
        let dirs = DirIndex::new(f.iter().map(|f| f.path.as_str()));
        let got = plan(&f, &dirs, false, &no_classifier);
        assert_eq!(
            names(&f, &got),
            vec![owned(&[("F/2.jpg", "main"), ("F/3.jpg", PAGE)])]
        );
        assert_eq!(got[0].anchor, None);
        assert!(got[0].images);

        // A decided folder item takes a late image, even one that sorts first.
        let mut f = files(&["F/0.jpg", "F/1.jpg", "F/2.jpg"]);
        for file in &mut f[1..] {
            file.groupable = false;
            file.item = Some(7);
        }
        let dirs = DirIndex::new(f.iter().map(|f| f.path.as_str()));
        let got = plan(&f, &dirs, false, &no_classifier);
        assert_eq!(got[0].members[0], (0, "main"));
        assert_eq!(got[0].anchor, Some(1));

        // Already one item: the anchor is the main file's item, so none is named.
        let mut f = files(&["F/1.jpg", "F/2.jpg"]);
        f[1].item = f[0].item;
        let dirs = DirIndex::new(f.iter().map(|f| f.path.as_str()));
        assert_eq!(plan(&f, &dirs, false, &no_classifier)[0].anchor, None);
    }
}
