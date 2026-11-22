//! Pages of a comic archive (CBZ, CBR, CB7, by the container sniffed from the file),
//! of a single image file, or of a folder of image files (an item that is a folder of
//! images: its files in natural order of their names).
//!
//! The pages are the archive's images in natural order (`page2` before `page10`),
//! without `__MACOSX/` and hidden entries: the cover rules (design §3) minus the
//! preference for a `cover*` name. A page is read when it is asked for, through the
//! same limits as covers: at most [`MAX_ENTRY_BYTES`] per page, decoded within the
//! reader's byte budget. Solid RAR and 7z archives can only reach a page by
//! decompressing everything before it, so a miss there decodes a run of pages
//! (up to [`RUN_PAGES`] / [`RUN_BYTES`]) in one pass and keeps them: paging forward
//! re-reads the archive once per run, not once per page. Kept pages are capped at
//! [`CACHE_BYTES`] per book.

use super::{
    cache::{Bytes, PageCache},
    image_mime, ReaderError, BUDGET,
};
use crate::{
    extract::{
        archive::{self, Container},
        ByteBudget,
    },
    thumbs::cover::{is_image_name, is_junk_entry, MAX_ENTRY_BYTES},
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// Pages decoded in one pass through a solid archive.
pub const RUN_PAGES: usize = 16;
/// Bytes of pages decoded in one pass through a solid archive.
pub const RUN_BYTES: u64 = 48 * 1024 * 1024;
/// Pages kept per open book.
pub const CACHE_BYTES: u64 = 96 * 1024 * 1024;
/// Pages listed at most (an archive of more images is cut off there).
pub const MAX_PAGES: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Archive {
        container: Container,
        solid: bool,
    },
    Image,
    /// One image file per page ([`ComicBook::files`]).
    Files,
}

/// An open comic (or image, or folder of images) for the reader.
#[derive(Debug)]
pub struct ComicBook {
    /// The archive or image; for a folder of images, its first page.
    path: Mutex<PathBuf>,
    source: Source,
    /// Entry names, in reading order (file names for a folder of images).
    pages: Vec<String>,
    /// For a folder of images: the file of each page.
    files: Mutex<Vec<PathBuf>>,
    cache: Mutex<PageCache<usize>>,
    /// Bytes being read at once ([`BUDGET`], shared by the open books).
    budget: &'static ByteBudget,
}

/// The page entries among `names`, in reading order.
pub fn page_order<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut pages: Vec<&str> = names
        .into_iter()
        .filter(|n| !is_junk_entry(n) && is_image_name(n))
        .collect();
    pages.sort_by_cached_key(|n| (crate::catalog::natural_sort_key(n), n.to_string()));
    pages.truncate(MAX_PAGES);
    pages.into_iter().map(str::to_owned).collect()
}

impl ComicBook {
    /// Open the archive at `path` and list its pages. An archive without images is an
    /// error (nothing to read).
    pub fn open(path: &Path) -> Result<ComicBook, ReaderError> {
        let container = archive::sniff(path)?.unwrap_or(Container::Zip);
        let names: Vec<String> = archive::list(path, container)?
            .into_iter()
            .map(|e| e.name)
            .collect();
        let pages = page_order(names.iter().map(String::as_str));
        if pages.is_empty() {
            return Err(ReaderError::Unreadable(
                "there are no pictures in this file".into(),
            ));
        }
        let solid = archive::is_solid(path, container)?;
        Ok(ComicBook {
            path: Mutex::new(path.to_owned()),
            source: Source::Archive { container, solid },
            pages,
            files: Mutex::new(Vec::new()),
            cache: Mutex::new(PageCache::new(CACHE_BYTES)),
            budget: &BUDGET,
        })
    }

    /// A single image file as a book of one page.
    pub fn image(path: &Path) -> Result<ComicBook, ReaderError> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        std::fs::metadata(path)?;
        Ok(ComicBook {
            path: Mutex::new(path.to_owned()),
            source: Source::Image,
            pages: vec![name],
            files: Mutex::new(Vec::new()),
            cache: Mutex::new(PageCache::new(CACHE_BYTES)),
            budget: &BUDGET,
        })
    }

    /// Image files as one book (an item that is a folder of images): a page per file,
    /// in natural order of their names (`page2` before `page10`), at most
    /// [`MAX_PAGES`]. Files that are not images are left out; none is an error. Pages
    /// are read like a comic's: same limits, budget and cache, and an online-only file
    /// is never downloaded ([`crate::cloud::open_local`]).
    pub fn files(files: Vec<PathBuf>) -> Result<ComicBook, ReaderError> {
        let name = |p: &PathBuf| {
            p.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let mut files: Vec<(String, PathBuf)> = files
            .into_iter()
            .map(|p| (name(&p), p))
            .filter(|(n, _)| !is_junk_entry(n) && is_image_name(n))
            .collect();
        files.sort_by_cached_key(|(n, p)| {
            (crate::catalog::natural_sort_key(n), n.clone(), p.clone())
        });
        files.truncate(MAX_PAGES);
        let Some((_, first)) = files.first() else {
            return Err(ReaderError::Unreadable(
                "there are no pictures in this folder".into(),
            ));
        };
        Ok(ComicBook {
            path: Mutex::new(first.clone()),
            source: Source::Files,
            pages: files.iter().map(|(n, _)| n.clone()).collect(),
            files: Mutex::new(files.into_iter().map(|(_, p)| p).collect()),
            cache: Mutex::new(PageCache::new(CACHE_BYTES)),
            budget: &BUDGET,
        })
    }

    /// For a folder of images: the file of each page, in reading order.
    pub fn page_files(&self) -> Vec<PathBuf> {
        self.files.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The files of a folder of images moved (Organize ran while it was open): read
    /// them from `files` now, in the order of [`ComicBook::page_files`]. Ignored when
    /// the count differs.
    pub fn relocate_files(&self, files: Vec<PathBuf>) {
        let mut current = self.files.lock().unwrap_or_else(|e| e.into_inner());
        if files.len() == current.len() {
            if let Some(first) = files.first() {
                *self.path.lock().unwrap_or_else(|e| e.into_inner()) = first.clone();
            }
            *current = files;
        }
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Entry names of the pages, in reading order.
    pub fn page_names(&self) -> &[String] {
        &self.pages
    }

    /// The file moved (Organize ran while it was open): read it from `path` now.
    pub fn relocate(&self, path: &Path) {
        *self.path.lock().unwrap_or_else(|e| e.into_inner()) = path.to_owned();
    }

    pub fn path(&self) -> PathBuf {
        self.path.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Whether page `n` is in memory already.
    pub fn is_cached(&self, n: usize) -> bool {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&n)
    }

    /// The bytes of page `n` (from 0) and their media type.
    pub fn page(&self, n: usize) -> Result<(Bytes, &'static str), ReaderError> {
        let name = self.pages.get(n).ok_or(ReaderError::OutOfRange(n))?;
        if let Some(hit) = self.cache.lock().unwrap_or_else(|e| e.into_inner()).get(&n) {
            return Ok(hit);
        }
        let path = self.path();
        let bytes = match self.source {
            Source::Image => {
                let size = std::fs::metadata(&path)?.len();
                if size > MAX_ENTRY_BYTES {
                    return Err(ReaderError::Unreadable(format!(
                        "the picture is larger than {} MB",
                        MAX_ENTRY_BYTES / (1024 * 1024)
                    )));
                }
                let _permit = self.budget.acquire(size);
                std::fs::read(&path)?
            }
            Source::Files => {
                let path = self
                    .files
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(n)
                    .cloned()
                    .ok_or(ReaderError::OutOfRange(n))?;
                read_image(&path, self.budget)?
            }
            Source::Archive {
                container,
                solid: true,
            } => return self.read_run(&path, container, n),
            Source::Archive { container, .. } => {
                let (bytes, _permit) =
                    archive::read(&path, container, name, MAX_ENTRY_BYTES, Some(self.budget))?;
                bytes
            }
        };
        let mime = image_mime(name, &bytes);
        let bytes = Arc::new(bytes);
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(n, bytes.clone(), mime);
        Ok((bytes, mime))
    }

    /// Decode pages `n..` of a solid archive in one pass and keep them.
    fn read_run(
        &self,
        path: &Path,
        container: Container,
        n: usize,
    ) -> Result<(Bytes, &'static str), ReaderError> {
        let end = (n + RUN_PAGES).min(self.pages.len());
        let wanted: Vec<&str> = self.pages[n..end].iter().map(String::as_str).collect();
        let run = archive::read_run(
            path,
            container,
            &wanted,
            MAX_ENTRY_BYTES,
            RUN_BYTES,
            Some(self.budget),
        )?;
        let mut found = None;
        {
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            for (name, bytes) in run {
                let Some(index) = self.pages[n..end].iter().position(|p| *p == name) else {
                    continue;
                };
                let mime = image_mime(&name, &bytes);
                let bytes = Arc::new(bytes);
                if index == 0 {
                    found = Some((bytes.clone(), mime));
                }
                cache.put(n + index, bytes, mime);
            }
        }
        match found {
            Some(page) => Ok(page),
            // Left out of the run (too large, encrypted…): read it alone for the reason.
            None => {
                let (bytes, _permit) = archive::read(
                    path,
                    container,
                    &self.pages[n],
                    MAX_ENTRY_BYTES,
                    Some(self.budget),
                )?;
                let mime = image_mime(&self.pages[n], &bytes);
                Ok((Arc::new(bytes), mime))
            }
        }
    }
}

/// The bytes of the image file at `path`, at most [`MAX_ENTRY_BYTES`], read within
/// `budget`; an online-only file fails without being downloaded
/// ([`crate::cloud::is_not_local`]).
fn read_image(path: &Path, budget: &ByteBudget) -> Result<Vec<u8>, ReaderError> {
    use std::io::Read;
    let file = crate::cloud::open_local(path)?;
    let size = file.metadata()?.len();
    if size > MAX_ENTRY_BYTES {
        return Err(ReaderError::Unreadable(format!(
            "the picture is larger than {} MB",
            MAX_ENTRY_BYTES / (1024 * 1024)
        )));
    }
    let _permit = budget.acquire(size);
    let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
    file.take(MAX_ENTRY_BYTES).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::archive::fixtures::{rar4, rar5, sevenz, RarOptions};

    fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut out);
            for (name, data) in entries {
                writer
                    .start_file(*name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        out.into_inner()
    }

    const PAGES: &[(&str, &[u8])] = &[
        ("Saga/page10.jpg", b"ten"),
        ("Saga/page2.jpg", b"two"),
        ("Saga/page1.jpg", b"one"),
        ("__MACOSX/Saga/._page1.jpg", b"junk"),
        ("Saga/.hidden.jpg", b"junk"),
        ("ComicInfo.xml", b"<ComicInfo/>"),
        ("Saga/notes.txt", b"not a page"),
    ];

    #[test]
    fn pages_are_images_in_natural_order() {
        assert_eq!(
            page_order(PAGES.iter().map(|(n, _)| *n)),
            ["Saga/page1.jpg", "Saga/page2.jpg", "Saga/page10.jpg"]
        );
    }

    #[test]
    fn every_container_lists_and_streams_pages() {
        let dir = tempfile::tempdir().unwrap();
        let solid = RarOptions {
            solid: true,
            ..RarOptions::default()
        };
        for (name, bytes) in [
            ("a.cbz", zip(PAGES)),
            ("b.cbr", rar4(PAGES, RarOptions::default())),
            ("c.cbr", rar5(PAGES, solid)),
            ("d.cb7", sevenz(PAGES, true)),
            ("e.cb7", sevenz(PAGES, false)),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let book = ComicBook::open(&path).unwrap();
            assert_eq!(book.page_count(), 3, "{name}");
            let texts: Vec<Vec<u8>> = (0..3).map(|n| book.page(n).unwrap().0.to_vec()).collect();
            assert_eq!(
                texts,
                [b"one".to_vec(), b"two".to_vec(), b"ten".to_vec()],
                "{name}"
            );
            assert_eq!(book.page(1).unwrap().1, "image/jpeg");
            assert!(
                matches!(book.page(3), Err(ReaderError::OutOfRange(3))),
                "{name}"
            );
        }
    }

    #[test]
    fn solid_archives_decode_a_run_of_pages_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let names: Vec<String> = (1..=40).map(|i| format!("p{i:02}.jpg")).collect();
        let entries: Vec<(&str, &[u8])> =
            names.iter().map(|n| (n.as_str(), n.as_bytes())).collect();
        let solid = RarOptions {
            solid: true,
            ..RarOptions::default()
        };
        for (name, bytes) in [
            ("s.cbr", rar5(&entries, solid)),
            ("s.cb7", sevenz(&entries, true)),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let book = ComicBook::open(&path).unwrap();
            assert_eq!(book.page(0).unwrap().0.as_slice(), b"p01.jpg");
            // The rest of the run came along.
            assert!(book.is_cached(RUN_PAGES - 1), "{name}");
            assert!(!book.is_cached(RUN_PAGES), "{name}");
            assert_eq!(book.page(20).unwrap().0.as_slice(), b"p21.jpg");
            assert!(book.is_cached(20 + RUN_PAGES - 1), "{name}");
        }
        // A non-solid archive reads page by page.
        let path = dir.path().join("plain.cb7");
        std::fs::write(&path, sevenz(&entries, false)).unwrap();
        let book = ComicBook::open(&path).unwrap();
        book.page(0).unwrap();
        assert!(!book.is_cached(1));
    }

    #[test]
    fn pages_over_the_entry_limit_are_refused_and_the_budget_is_returned() {
        let dir = tempfile::tempdir().unwrap();
        let big = vec![0u8; (MAX_ENTRY_BYTES + 1) as usize];
        let path = dir.path().join("big.cbz");
        std::fs::write(&path, zip(&[("p1.jpg", b"one"), ("p2.jpg", &big)])).unwrap();
        let mut book = ComicBook::open(&path).unwrap();
        let budget: &'static ByteBudget = Box::leak(Box::new(ByteBudget::new(1024)));
        book.budget = budget;
        let (page, _) = book.page(0).unwrap();
        assert_eq!(
            budget.in_use(),
            0,
            "the permit is given back once the page is read"
        );
        drop(page);
        let err = book.page(1).unwrap_err();
        assert!(matches!(err, ReaderError::Unreadable(_)), "{err}");
        assert!(err.to_string().contains("larger"), "{err}");
        assert_eq!(budget.in_use(), 0);
        // A page waits for the budget while others are being read.
        let held = budget.acquire(1024);
        let waiter = std::thread::spawn(move || {
            let t = std::time::Instant::now();
            let fresh = ComicBook::open(&path).unwrap();
            let fresh = ComicBook { budget, ..fresh };
            fresh.page(0).unwrap();
            t.elapsed()
        });
        std::thread::sleep(std::time::Duration::from_millis(150));
        drop(held);
        assert!(waiter.join().unwrap() >= std::time::Duration::from_millis(100));
    }

    #[test]
    fn archives_without_pictures_and_moved_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("text.cbz");
        std::fs::write(&path, zip(&[("readme.txt", b"hi")])).unwrap();
        assert!(matches!(
            ComicBook::open(&path),
            Err(ReaderError::Unreadable(_))
        ));
        let path = dir.path().join("a.cbz");
        std::fs::write(&path, zip(PAGES)).unwrap();
        let book = ComicBook::open(&path).unwrap();
        let moved = dir.path().join("moved.cbz");
        std::fs::rename(&path, &moved).unwrap();
        assert!(matches!(book.page(0), Err(ReaderError::Io(_))));
        book.relocate(&moved);
        assert_eq!(book.page(0).unwrap().0.as_slice(), b"one");
    }

    #[test]
    fn a_picture_is_a_book_of_one_page() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("map.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let book = ComicBook::image(&path).unwrap();
        assert_eq!(book.page_count(), 1);
        let (bytes, mime) = book.page(0).unwrap();
        assert_eq!((bytes.len(), mime), (12, "image/png"));
        assert!(book.page(1).is_err());
    }

    #[test]
    fn a_folder_of_pictures_is_a_book_of_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for (name, data) in [
            ("page10.jpg", &b"ten"[..]),
            ("page2.png", b"\x89PNG\r\n\x1a\ntwo"),
            ("page1.jpg", b"one"),
            ("notes.txt", b"not a page"),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, data).unwrap();
            paths.push(path);
        }
        let book = ComicBook::files(paths).unwrap();
        assert_eq!(book.page_names(), ["page1.jpg", "page2.png", "page10.jpg"]);
        assert_eq!(book.page(0).unwrap().0.as_slice(), b"one");
        assert_eq!(book.page(1).unwrap().1, "image/png");
        assert_eq!(book.page(2).unwrap().0.as_slice(), b"ten");
        assert!(book.is_cached(2));
        assert!(matches!(book.page(3), Err(ReaderError::OutOfRange(3))));
        assert_eq!(book.path(), dir.path().join("page1.jpg"));

        // The files moved: read from where they are now.
        let moved = dir.path().join("moved");
        std::fs::create_dir(&moved).unwrap();
        let mut now = Vec::new();
        for file in book.page_files() {
            let to = moved.join(file.file_name().unwrap());
            std::fs::rename(&file, &to).unwrap();
            now.push(to);
        }
        let book = ComicBook {
            cache: Mutex::new(PageCache::new(CACHE_BYTES)),
            ..book
        };
        assert!(matches!(book.page(0), Err(ReaderError::Io(_))));
        book.relocate_files(now);
        assert_eq!(book.page(0).unwrap().0.as_slice(), b"one");
        assert_eq!(book.path(), moved.join("page1.jpg"));

        // Over the entry limit: refused, the budget given back.
        let big = dir.path().join("big.jpg");
        std::fs::write(&big, vec![0u8; (MAX_ENTRY_BYTES + 1) as usize]).unwrap();
        let small = dir.path().join("small.jpg");
        std::fs::write(&small, b"s").unwrap();
        let budget: &'static ByteBudget = Box::leak(Box::new(ByteBudget::new(1024)));
        let book = ComicBook {
            budget,
            ..ComicBook::files(vec![big, small]).unwrap()
        };
        assert!(matches!(book.page(0), Err(ReaderError::Unreadable(_))));
        assert_eq!(book.page(1).unwrap().0.as_slice(), b"s");
        assert_eq!(budget.in_use(), 0);

        // No pictures at all.
        assert!(matches!(
            ComicBook::files(vec![dir.path().join("notes.txt")]),
            Err(ReaderError::Unreadable(_))
        ));
    }

    #[test]
    fn committed_fixtures_open() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        for name in ["rar4.cbr", "rar5-solid.cbr", "comic.cb7", "zip-named.cbr"] {
            let book = ComicBook::open(&fixtures.join(name)).unwrap();
            assert_eq!(
                book.page_names(),
                ["Saga 001/cover.png", "Saga 001/page01.png"],
                "{name}"
            );
            let (bytes, mime) = book.page(0).unwrap();
            assert_eq!(mime, "image/png");
            let image = crate::thumbs::cover::decode(&bytes, None).unwrap();
            assert_eq!(
                (image.width(), image.height()),
                (40, 60),
                "{name}: the red cover"
            );
        }
    }
}
