//! Cover thumbnails (design §3, §4.1): `.archivist/thumbs/<2 hex>/<hex hash>-<px>.jpg`.
//!
//! A thumbnail is derived from content only, so it is keyed by the blob's hash: a moved,
//! renamed or duplicated file reuses it. Two sizes are written at once from one decode
//! ([`ThumbSize::Small`], 256 px, and [`ThumbSize::Large`], 512 px, on the long edge;
//! smaller images are not enlarged). A file without a readable cover gets a marker
//! `<hex hash>.none` (holding [`THUMB_VERSION`]) so it is not tried again; bumping the
//! version retries them. The folder is disposable: deleting it only means thumbnails
//! are generated again.
//!
//! Sources ([`cover`]): CBZ / CBR / CB7 and plain ZIP / RAR / 7z (the container is
//! sniffed, not taken from the extension) — an image named `cover*`, else the first
//! image in natural order (`__MACOSX/` and hidden entries skipped); EPUB — the OPF cover
//! (`properties="cover-image"`, `<meta name="cover">`), else the first image of the
//! first spine document; PDF — page 1 drawn by PDFium in a helper process when a
//! [`RenderConfig`] is set ([`render`]), else (or when that fails) the largest JPEG or
//! 8-bit raw/Flate image on page 1; plain JPEG/PNG/GIF/WebP files.
//!
//! Generating never needs the library lock: [`Thumbs`] is a cheap, cloneable handle
//! (`Send + Sync`) and [`ThumbSource`]s are looked up once with
//! [`crate::Library::thumb_sources`], so an app can render covers on a worker thread
//! while the library is busy.

pub(crate) mod cover;
pub mod render;

pub use render::RenderConfig;

use crate::{
    extract::{ByteBudget, ReadError},
    hash::ContentHash,
    Error, Result,
};
use image::{imageops::FilterType, DynamicImage};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::ErrorKind,
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

/// Folder of the cache inside `.archivist/`.
pub const THUMB_DIR: &str = "thumbs";
/// Bump when cover selection or rendering changes: "no cover" markers of older
/// versions are retried. (Existing thumbnails are kept; delete the folder to redo them.)
/// 3: PDF page rendering, so PDFs that had no cover are tried again.
pub const THUMB_VERSION: u32 = 3;
/// Written after the version in a PDF's "no cover" marker when no renderer was set:
/// retried once one is.
const UNRENDERED: &str = "unrendered";
/// JPEG quality of the cached files.
const QUALITY: u8 = 85;
/// Files rendered at the same time by [`Thumbs::generate_all`] (each may hold up to
/// `cover::MAX_DECODE_BYTES` of pixels).
const MAX_THREADS: usize = 4;

/// Thumbnail size (long edge).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThumbSize {
    /// 256 px: grids.
    Small,
    /// 512 px: the inspector, large grids, high-DPI screens.
    Large,
}

impl ThumbSize {
    pub const ALL: [ThumbSize; 2] = [ThumbSize::Small, ThumbSize::Large];

    /// Long edge in pixels.
    pub fn px(self) -> u32 {
        match self {
            ThumbSize::Small => 256,
            ThumbSize::Large => 512,
        }
    }
}

/// What the cache knows about one blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cached {
    /// The thumbnail file.
    Hit(PathBuf),
    /// The file has no readable cover (with this [`THUMB_VERSION`]).
    NoCover,
    /// Not generated yet.
    Unknown,
}

/// A blob to render: its content hash, media type, size and where to read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThumbSource {
    pub hash: ContentHash,
    pub media_type: String,
    pub size: u64,
    /// Absolute on-disk path of a present (not cloud-only) location.
    pub path: PathBuf,
}

/// Result of rendering one source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Generated {
    /// Both sizes were written.
    Written,
    /// No readable cover; a marker was written.
    NoCover,
}

/// Progress of [`Thumbs::generate_all`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThumbProgress {
    pub done: u64,
    pub total: u64,
    pub hash: ContentHash,
}

/// Receives thumbnail progress. Called from worker threads, hence `Sync`.
pub trait ThumbSink: Sync {
    fn progress(&self, update: ThumbProgress);
}

impl<F: Fn(ThumbProgress) + Sync> ThumbSink for F {
    fn progress(&self, update: ThumbProgress) {
        self(update)
    }
}

impl ThumbSink for crate::scan::NoProgress {
    fn progress(&self, _update: ThumbProgress) {}
}

/// What [`Thumbs::generate_all`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ThumbReport {
    /// Thumbnails rendered now.
    pub generated: usize,
    /// Already cached (thumbnail or "no cover" marker).
    pub cached: usize,
    /// Files found to have no readable cover now.
    pub no_cover: usize,
    /// Hashes asked for that have no present file (unknown, missing or cloud-only).
    pub unavailable: usize,
    /// `(hash, message)` of files that could not be read (not cached: retried later).
    pub errors: Vec<(String, String)>,
    pub cancelled: bool,
}

/// Handle on a library's thumbnail cache. Cheap to clone, `Send + Sync`, and needs no
/// library lock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumbs {
    dir: PathBuf,
    renderer: Option<RenderConfig>,
}

/// What the page renderer did for one PDF.
enum PageRender {
    /// No renderer (or it could not run): the cover comes from embedded images.
    Off,
    /// It was tried (now or, for a file that crashed it, before) and gave nothing.
    Tried,
    Image(DynamicImage),
}

impl Thumbs {
    /// The cache of the library whose `.archivist/` folder is `meta_dir`.
    pub fn new(meta_dir: &Path) -> Thumbs {
        Thumbs {
            dir: meta_dir.join(THUMB_DIR),
            renderer: None,
        }
    }

    /// Draw PDF covers with this page renderer (`None`: embedded images only).
    pub fn with_renderer(mut self, renderer: Option<RenderConfig>) -> Thumbs {
        self.renderer = renderer;
        self
    }

    pub fn renderer(&self) -> Option<&RenderConfig> {
        self.renderer.as_ref()
    }

    /// The cache folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn shard(&self, hash: &ContentHash) -> PathBuf {
        self.dir.join(&hash.to_hex()[..2])
    }

    /// Where the thumbnail of `hash` at `size` is (or would be) cached.
    pub fn path(&self, hash: &ContentHash, size: ThumbSize) -> PathBuf {
        self.shard(hash)
            .join(format!("{}-{}.jpg", hash.to_hex(), size.px()))
    }

    fn marker(&self, hash: &ContentHash) -> PathBuf {
        self.shard(hash).join(format!("{}.none", hash.to_hex()))
    }

    /// What the cache holds for `hash` at `size`, without reading the file.
    pub fn lookup(&self, hash: &ContentHash, size: ThumbSize) -> Cached {
        let path = self.path(hash, size);
        if path.is_file() {
            return Cached::Hit(path);
        }
        let Ok(text) = fs::read_to_string(self.marker(hash)) else {
            return Cached::Unknown;
        };
        let mut words = text.split_whitespace();
        let current = words
            .next()
            .and_then(|v| v.parse::<u32>().ok())
            .is_some_and(|v| v >= THUMB_VERSION);
        // A PDF looked at without a renderer gets another chance with one.
        let unrendered = words.next() == Some(UNRENDERED);
        if current && !(unrendered && self.renderer.is_some()) {
            Cached::NoCover
        } else {
            Cached::Unknown
        }
    }

    /// Marks a PDF that stopped the render helper (crash or timeout): not rendered
    /// again until [`THUMB_VERSION`] changes.
    fn no_render_marker(&self, hash: &ContentHash) -> PathBuf {
        self.shard(hash).join(format!("{}.norender", hash.to_hex()))
    }

    fn render_failed_before(&self, hash: &ContentHash) -> bool {
        fs::read_to_string(self.no_render_marker(hash))
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .is_some_and(|v| v >= THUMB_VERSION)
    }

    /// Page 1 of a PDF through the render helper, when one is set. Only an I/O error
    /// reading the file is an error; everything else falls back to embedded images.
    fn render_page(&self, source: &ThumbSource) -> Result<PageRender> {
        let Some(config) = &self.renderer else {
            return Ok(PageRender::Off);
        };
        if self.render_failed_before(&source.hash) {
            return Ok(PageRender::Tried);
        }
        // The helper's own size cap (much larger than lopdf's: PDFium reads lazily from
        // disk). No nesting pre-scan: it protects lopdf in this process, while a
        // helper that overflows its stack only ends itself (a crash, marked below).
        if fs::metadata(&source.path)?.len() > config.max_bytes() {
            return Ok(PageRender::Tried);
        }
        match render::render(config, &source.path, ThumbSize::Large.px()) {
            render::Outcome::Image(image) => Ok(PageRender::Image(image)),
            render::Outcome::Declined(message) => {
                tracing::debug!(path = %source.path.display(), %message, "page not rendered");
                Ok(PageRender::Tried)
            }
            render::Outcome::Crashed(message) => {
                tracing::warn!(path = %source.path.display(), %message, "the page renderer failed on this file; not rendering it again");
                fs::create_dir_all(self.shard(&source.hash))?;
                write_replace(
                    &self.no_render_marker(&source.hash),
                    THUMB_VERSION.to_string().as_bytes(),
                )?;
                Ok(PageRender::Tried)
            }
            render::Outcome::Unavailable(message) => {
                tracing::warn!(%message, "page renderer not available");
                Ok(PageRender::Off)
            }
        }
    }

    /// Render and cache both sizes for `source` (replacing what is cached). A file that
    /// cannot be read (opened, or read later: gone, locked, offline) is an error and
    /// nothing is cached, so it is retried; a file that reads but has no decodable cover
    /// is cached as [`Generated::NoCover`]. An "attempting" marker guards the parse: if
    /// the process dies reading this file, it counts as having no cover next time
    /// (retried when [`THUMB_VERSION`] changes).
    pub fn generate(&self, source: &ThumbSource) -> Result<Generated> {
        self.generate_with(source, None)
    }

    fn attempt_marker(&self, hash: &ContentHash) -> PathBuf {
        self.shard(hash).join(format!("{}.attempt", hash.to_hex()))
    }

    fn generate_with(
        &self,
        source: &ThumbSource,
        budget: Option<&ByteBudget>,
    ) -> Result<Generated> {
        // Transient problems (gone, locked, offline, evicted to the cloud since the last
        // scan: review C13) must not be cached as "no cover".
        crate::cloud::open_local(&source.path)?;
        let marker = self.attempt_marker(&source.hash);
        let attempt = match crate::attempt::begin(&marker, i64::from(THUMB_VERSION)) {
            crate::attempt::Begin::Go(attempt) => attempt,
            crate::attempt::Begin::Crashed => {
                tracing::warn!(path = %source.path.display(), "reading this file stopped the program last time; no cover");
                let result = self.mark_no_cover(&source.hash, false);
                crate::attempt::clear(&marker);
                return result;
            }
        };
        let pdf = cover::kind(&source.path, &source.media_type) == cover::Kind::Pdf;
        let page = if pdf {
            self.render_page(source)?
        } else {
            PageRender::Off
        };
        // Without a renderer, a PDF without a cover is looked at again once there is one.
        let unrendered = pdf && matches!(page, PageRender::Off);
        let found = match page {
            PageRender::Image(image) => Ok(Some(image)),
            PageRender::Off | PageRender::Tried => match catch_unwind(AssertUnwindSafe(|| {
                cover::cover(&source.path, &source.media_type, budget)
            })) {
                Ok(found) => found,
                Err(_) => Err(ReadError::Bad("cover reader panicked".to_owned())),
            },
        };
        let image = match found {
            Ok(Some(image)) => image,
            Ok(None) => return self.mark_no_cover(&source.hash, unrendered),
            Err(ReadError::Io(e)) => return Err(Error::Io(e)),
            Err(ReadError::Bad(message)) => {
                tracing::debug!(path = %source.path.display(), %message, "no thumbnail");
                return self.mark_no_cover(&source.hash, unrendered);
            }
        };
        let rendered = catch_unwind(AssertUnwindSafe(|| encode_sizes(&image)))
            .unwrap_or_else(|_| Err("thumbnail encoder panicked".to_owned()));
        drop(attempt);
        let files = match rendered {
            Ok(files) => files,
            Err(message) => {
                tracing::debug!(path = %source.path.display(), %message, "thumbnail not encoded");
                return self.mark_no_cover(&source.hash, false);
            }
        };
        fs::create_dir_all(self.shard(&source.hash))?;
        for (size, bytes) in files {
            write_replace(&self.path(&source.hash, size), &bytes)?;
        }
        let _ = fs::remove_file(self.marker(&source.hash));
        Ok(Generated::Written)
    }

    /// `unrendered`: a PDF looked at without a page renderer.
    fn mark_no_cover(&self, hash: &ContentHash, unrendered: bool) -> Result<Generated> {
        fs::create_dir_all(self.shard(hash))?;
        let text = if unrendered {
            format!("{THUMB_VERSION} {UNRENDERED}")
        } else {
            THUMB_VERSION.to_string()
        };
        write_replace(&self.marker(hash), text.as_bytes())?;
        Ok(Generated::NoCover)
    }

    /// The cached thumbnail of `source` at `size`, rendering it first if needed.
    /// `None`: the file has no readable cover.
    pub fn get_or_generate(
        &self,
        source: &ThumbSource,
        size: ThumbSize,
    ) -> Result<Option<PathBuf>> {
        match self.lookup(&source.hash, size) {
            Cached::Hit(path) => Ok(Some(path)),
            Cached::NoCover => Ok(None),
            Cached::Unknown => Ok(match self.generate(source)? {
                Generated::Written => Some(self.path(&source.hash, size)),
                Generated::NoCover => None,
            }),
        }
    }

    /// Render every source that is not cached yet, a few at a time (at most
    /// [`crate::extract`]'s PDF byte budget of PDFs in memory at once). Set `cancel` to
    /// stop after the files being rendered.
    pub fn generate_all(
        &self,
        sources: &[ThumbSource],
        progress: &dyn ThumbSink,
        cancel: &AtomicBool,
    ) -> ThumbReport {
        let mut report = ThumbReport::default();
        let todo: Vec<&ThumbSource> = sources
            .iter()
            .filter(|s| {
                let cached = ThumbSize::ALL
                    .iter()
                    .all(|size| self.lookup(&s.hash, *size) != Cached::Unknown);
                if cached {
                    report.cached += 1;
                }
                !cached
            })
            .collect();
        let total = todo.len() as u64;
        let done = AtomicU64::new(0);
        let budget = ByteBudget::new(crate::extract::PDF_BUDGET_BYTES);
        let threads = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .clamp(1, MAX_THREADS);
        let run = || {
            todo.par_iter()
                .map(|source| {
                    if cancel.load(Ordering::Relaxed) {
                        return None;
                    }
                    let pdf = source.media_type == "application/pdf"
                        && source.size <= crate::extract::MAX_PDF_BYTES;
                    let _permit = pdf.then(|| budget.acquire(source.size));
                    if cancel.load(Ordering::Relaxed) {
                        return None;
                    }
                    let result = self.generate_with(source, Some(&budget));
                    progress.progress(ThumbProgress {
                        done: done.fetch_add(1, Ordering::Relaxed) + 1,
                        total,
                        hash: source.hash,
                    });
                    Some((source.hash, result))
                })
                .collect::<Vec<_>>()
        };
        let results = match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
            Ok(pool) => pool.install(run),
            Err(_) => run(),
        };
        for result in results {
            match result {
                None => report.cancelled = true,
                Some((_, Ok(Generated::Written))) => report.generated += 1,
                Some((_, Ok(Generated::NoCover))) => report.no_cover += 1,
                Some((hash, Err(e))) => report.errors.push((hash.to_string(), e.to_string())),
            }
        }
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
        }
        report
    }

    /// Delete the whole cache (it is regenerated on demand).
    pub fn clear(&self) -> Result<()> {
        match fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(Error::Io(e)),
            _ => Ok(()),
        }
    }
}

/// Picks an item's cover blob: the preferred one, else a `main` one, else any, among
/// blobs with a present location.
const COVER_SQL: &str = "SELECT b.hash FROM blobs b
     WHERE b.item_id = ?1
       AND EXISTS (SELECT 1 FROM locations l WHERE l.hash = b.hash AND l.state = 'present')
     ORDER BY b.preferred DESC, b.role = 'main' DESC, b.hash LIMIT 1";

impl crate::catalog::Catalog {
    /// The blob whose cover stands for each of `item_ids` (by [`crate::catalog::ItemSummary::id`]):
    /// its preferred file, else a main one, else any present one. Items without a
    /// present file are left out.
    pub fn cover_hashes(&self, item_ids: &[i64]) -> Result<Vec<(i64, ContentHash)>> {
        let mut stmt = self.conn().prepare_cached(COVER_SQL)?;
        let mut out = Vec::with_capacity(item_ids.len());
        for &id in item_ids {
            let hash: Option<ContentHash> =
                rusqlite::OptionalExtension::optional(stmt.query_row([id], |r| r.get(0)))?;
            out.extend(hash.map(|h| (id, h)));
        }
        Ok(out)
    }

    /// [`crate::catalog::Catalog::cover_hashes`] of every item.
    pub fn cover_hashes_all(&self) -> Result<Vec<(i64, ContentHash)>> {
        let ids: Vec<i64> = self
            .conn()
            .prepare("SELECT id FROM items ORDER BY sort_title, id")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        self.cover_hashes(&ids)
    }
}

/// Encode `image` at every [`ThumbSize`] as JPEG.
fn encode_sizes(image: &DynamicImage) -> std::result::Result<Vec<(ThumbSize, Vec<u8>)>, String> {
    let large = ThumbSize::Large.px();
    // A box filter first takes huge scans down cheaply; Lanczos does the final step.
    let mut base = if image.width().max(image.height()) > large * 4 {
        image.thumbnail(large * 2, large * 2)
    } else {
        image.clone()
    };
    let mut out = Vec::new();
    for size in [ThumbSize::Large, ThumbSize::Small] {
        let px = size.px();
        if base.width().max(base.height()) > px {
            base = base.resize(px, px, FilterType::Lanczos3);
        }
        out.push((size, encode_jpeg(&base)?));
    }
    Ok(out)
}

/// JPEG bytes of `image`, flattened onto white when it has transparency.
fn encode_jpeg(image: &DynamicImage) -> std::result::Result<Vec<u8>, String> {
    let rgb = if image.color().has_alpha() {
        let rgba = image.to_rgba8();
        let mut rgb = image::RgbImage::new(rgba.width(), rgba.height());
        for (out, px) in rgb.pixels_mut().zip(rgba.pixels()) {
            let alpha = u16::from(px[3]);
            for c in 0..3 {
                out[c] = ((u16::from(px[c]) * alpha + 255 * (255 - alpha)) / 255) as u8;
            }
        }
        rgb
    } else {
        image.to_rgb8()
    };
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, QUALITY)
        .encode_image(&rgb)
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

/// Write via a uniquely named temp file and a replacing rename, so readers never see a
/// half-written file and concurrent writers of the same thumbnail do not clash. Not
/// synced: the cache is disposable.
fn write_replace(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut tmp_name = path.file_name().unwrap_or_default().to_owned();
    tmp_name.push(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    let tmp = path.with_file_name(tmp_name);
    let result = fs::write(&tmp, bytes).and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(result?)
}

#[cfg(test)]
pub(crate) mod test_images {
    //! Tiny encoded images and cover-bearing files for tests.
    use image::{ImageFormat, Rgb, RgbImage};
    use std::io::{Cursor, Write};

    /// A `w`×`h` image filled with `color`, encoded as `format`.
    pub fn encoded(w: u32, h: u32, color: [u8; 3], format: ImageFormat) -> Vec<u8> {
        let image = RgbImage::from_pixel(w, h, Rgb(color));
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    pub fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut out);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            for (name, content) in entries {
                zip.start_file(*name, options).unwrap();
                zip.write_all(content).unwrap();
            }
            zip.finish().unwrap();
        }
        out.into_inner()
    }

    /// A one-page PDF whose page shows the given image XObjects
    /// (`(dictionary entries, data)`).
    pub fn pdf_with_images(images: Vec<(lopdf::Dictionary, Vec<u8>)>) -> Vec<u8> {
        use lopdf::{dictionary, Document, Object, Stream};
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let mut xobjects = lopdf::Dictionary::new();
        for (i, (dict, data)) in images.into_iter().enumerate() {
            let mut stream = Stream::new(dict, data);
            stream.allows_compression = false;
            let id = doc.add_object(stream);
            xobjects.set(format!("Im{i}"), id);
        }
        let content_id = doc.add_object(Stream::new(
            dictionary! {},
            b"q 1 0 0 1 0 0 cm /Im0 Do Q".to_vec(),
        ));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => dictionary! { "XObject" => xobjects },
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog_id);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::test_images::*;
    use super::*;
    use image::{GenericImageView, ImageFormat};
    use lopdf::dictionary;

    fn source(dir: &Path, name: &str, bytes: &[u8], media_type: &str) -> ThumbSource {
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        ThumbSource {
            hash: ContentHash::from(blake3::hash(bytes)),
            media_type: media_type.into(),
            size: bytes.len() as u64,
            path,
        }
    }

    fn color_at_center(path: &Path) -> [u8; 3] {
        let image = image::open(path).unwrap();
        let px = image.get_pixel(image.width() / 2, image.height() / 2);
        [px[0], px[1], px[2]]
    }

    fn close(a: [u8; 3], b: [u8; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 12)
    }

    #[test]
    fn cbz_cover_is_rendered_at_both_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let red = encoded(600, 900, [220, 20, 20], ImageFormat::Png);
        let blue = encoded(40, 60, [20, 20, 220], ImageFormat::Jpeg);
        let cbz = zip_bytes(&[
            ("page10.png", &blue),
            ("page2.png", &red),
            ("__MACOSX/._page1.png", b"junk"),
            ("ComicInfo.xml", b"<ComicInfo/>"),
        ]);
        let src = source(dir.path(), "a.cbz", &cbz, "application/vnd.comicbook+zip");
        let thumbs = Thumbs::new(&dir.path().join(".archivist"));
        assert_eq!(thumbs.lookup(&src.hash, ThumbSize::Small), Cached::Unknown);
        assert_eq!(thumbs.generate(&src).unwrap(), Generated::Written);
        let large = thumbs.path(&src.hash, ThumbSize::Large);
        let small = thumbs.path(&src.hash, ThumbSize::Small);
        assert_eq!(image::image_dimensions(&large).unwrap(), (341, 512));
        assert_eq!(image::image_dimensions(&small).unwrap(), (171, 256));
        assert!(close(color_at_center(&large), [220, 20, 20]));
        assert_eq!(
            thumbs.lookup(&src.hash, ThumbSize::Small),
            Cached::Hit(small)
        );
        assert!(large.starts_with(thumbs.dir().join(&src.hash.to_hex()[..2])));
    }

    #[test]
    fn small_images_are_not_enlarged() {
        let dir = tempfile::tempdir().unwrap();
        let tiny = encoded(40, 30, [0, 200, 0], ImageFormat::Png);
        let src = source(
            dir.path(),
            "cover.zip",
            &zip_bytes(&[("x/Cover.png", &tiny)]),
            "application/zip",
        );
        let thumbs = Thumbs::new(dir.path());
        thumbs.generate(&src).unwrap();
        assert_eq!(
            image::image_dimensions(thumbs.path(&src.hash, ThumbSize::Large)).unwrap(),
            (40, 30)
        );
    }

    #[test]
    fn epub_cover_from_opf_and_from_first_page() {
        let dir = tempfile::tempdir().unwrap();
        let container = br#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#;
        let green = encoded(300, 400, [10, 200, 10], ImageFormat::Jpeg);
        let red = encoded(300, 400, [200, 10, 10], ImageFormat::Png);
        let opf = br#"<package><metadata><meta name="cover" content="c"/></metadata><manifest>
            <item id="c" href="images/front.jpg" media-type="image/jpeg"/>
            <item id="p" href="text/p1.xhtml" media-type="application/xhtml+xml"/>
            <item id="r" href="images/other.png" media-type="image/png"/>
          </manifest><spine><itemref idref="p"/></spine></package>"#;
        let page = br#"<html><body><img src="../images/other.png"/></body></html>"#;
        let epub = zip_bytes(&[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container),
            ("OEBPS/content.opf", opf),
            ("OEBPS/text/p1.xhtml", page),
            ("OEBPS/images/front.jpg", &green),
            ("OEBPS/images/other.png", &red),
        ]);
        let src = source(dir.path(), "a.epub", &epub, "application/epub+zip");
        let thumbs = Thumbs::new(dir.path());
        assert_eq!(thumbs.generate(&src).unwrap(), Generated::Written);
        assert!(close(
            color_at_center(&thumbs.path(&src.hash, ThumbSize::Small)),
            [10, 200, 10]
        ));

        // Without a declared cover: the first image of the first spine document.
        let opf = br#"<package><manifest>
            <item id="p" href="text/p1.xhtml" media-type="application/xhtml+xml"/>
          </manifest><spine><itemref idref="p"/></spine></package>"#;
        let epub = zip_bytes(&[
            ("META-INF/container.xml", container),
            ("OEBPS/content.opf", opf),
            ("OEBPS/text/p1.xhtml", page),
            ("OEBPS/images/other.png", &red),
        ]);
        let src = source(dir.path(), "b.epub", &epub, "application/epub+zip");
        assert_eq!(thumbs.generate(&src).unwrap(), Generated::Written);
        assert!(close(
            color_at_center(&thumbs.path(&src.hash, ThumbSize::Small)),
            [200, 10, 10]
        ));
    }

    #[test]
    fn pdf_jpeg_and_flate_images() {
        let dir = tempfile::tempdir().unwrap();
        let thumbs = Thumbs::new(dir.path());
        // The larger of two images wins.
        let small = encoded(20, 20, [0, 0, 200], ImageFormat::Jpeg);
        let big = encoded(200, 300, [200, 200, 0], ImageFormat::Jpeg);
        let jpeg = |w: i64, h: i64| {
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => w, "Height" => h,
                "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "DCTDecode",
            }
        };
        let pdf = pdf_with_images(vec![(jpeg(20, 20), small), (jpeg(200, 300), big)]);
        let src = source(dir.path(), "a.pdf", &pdf, "application/pdf");
        assert_eq!(thumbs.generate(&src).unwrap(), Generated::Written);
        let path = thumbs.path(&src.hash, ThumbSize::Small);
        assert_eq!(image::image_dimensions(&path).unwrap(), (171, 256));
        assert!(close(color_at_center(&path), [200, 200, 0]));

        // Flate-compressed gray pixels with PNG predictors.
        let (w, h) = (30usize, 20usize);
        let mut rows = Vec::new();
        for _ in 0..h {
            rows.push(0u8);
            rows.extend(std::iter::repeat_n(90u8, w));
        }
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut z, &rows).unwrap();
        let data = z.finish().unwrap();
        let dict = dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64,
            "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8, "Filter" => "FlateDecode",
            "DecodeParms" => dictionary! { "Predictor" => 15, "Columns" => w as i64, "Colors" => 1 },
        };
        let pdf = pdf_with_images(vec![(dict, data)]);
        let src = source(dir.path(), "b.pdf", &pdf, "application/pdf");
        assert_eq!(thumbs.generate(&src).unwrap(), Generated::Written);
        let path = thumbs.path(&src.hash, ThumbSize::Large);
        assert_eq!(image::image_dimensions(&path).unwrap(), (30, 20));
        assert!(close(color_at_center(&path), [90, 90, 90]));
    }

    #[test]
    fn files_without_covers_are_remembered_and_unreadable_ones_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let thumbs = Thumbs::new(dir.path());
        let text_pdf = crate::thumbs::test_images::pdf_with_images(Vec::new());
        let src = source(dir.path(), "text.pdf", &text_pdf, "application/pdf");
        assert_eq!(thumbs.generate(&src).unwrap(), Generated::NoCover);
        assert_eq!(thumbs.lookup(&src.hash, ThumbSize::Large), Cached::NoCover);
        assert_eq!(
            thumbs.get_or_generate(&src, ThumbSize::Small).unwrap(),
            None
        );

        let garbage = source(
            dir.path(),
            "bad.cbz",
            b"PK\x03\x04 nope",
            "application/vnd.comicbook+zip",
        );
        assert_eq!(thumbs.generate(&garbage).unwrap(), Generated::NoCover);
        let cbr = source(
            dir.path(),
            "a.cbr",
            b"Rar!",
            "application/vnd.comicbook-rar",
        );
        assert_eq!(thumbs.generate(&cbr).unwrap(), Generated::NoCover);

        let mut gone = src.clone();
        gone.hash = ContentHash([7; 32]);
        gone.path = dir.path().join("vanished.pdf");
        assert!(thumbs.generate(&gone).is_err());
        assert_eq!(thumbs.lookup(&gone.hash, ThumbSize::Small), Cached::Unknown);

        // A stale marker version is retried.
        fs::write(thumbs.marker(&src.hash), "0").unwrap();
        assert_eq!(thumbs.lookup(&src.hash, ThumbSize::Small), Cached::Unknown);
    }

    #[test]
    fn nested_pdfs_and_crash_markers_mean_no_cover() {
        let dir = tempfile::tempdir().unwrap();
        let thumbs = Thumbs::new(dir.path());
        // The reviewer's probe: refused by the pre-scan, not a stack overflow.
        let evil = crate::extract::pdfsafe::tests::nested_pdf(100_000);
        let src = source(dir.path(), "evil.pdf", &evil, "application/pdf");
        assert_eq!(thumbs.generate(&src).unwrap(), Generated::NoCover);
        assert!(!thumbs.attempt_marker(&src.hash).exists());

        // A marker left by a process that died while reading this file among others
        // is only a suspect (C28): the file is tried again, alone, and is fine.
        let img = encoded(50, 50, [1, 2, 3], ImageFormat::Png);
        let cbz = zip_bytes(&[("p.png", &img)]);
        let src = source(dir.path(), "a.cbz", &cbz, "application/vnd.comicbook+zip");
        fs::create_dir_all(thumbs.shard(&src.hash)).unwrap();
        fs::write(thumbs.attempt_marker(&src.hash), THUMB_VERSION.to_string()).unwrap();
        assert_eq!(thumbs.generate(&src).unwrap(), Generated::Written);
        assert!(!thumbs.attempt_marker(&src.hash).exists());
        thumbs.clear().unwrap();
        // A marker left by a process that died while reading the file alone: no cover,
        // and not retried until THUMB_VERSION changes.
        fs::create_dir_all(thumbs.shard(&src.hash)).unwrap();
        fs::write(
            thumbs.attempt_marker(&src.hash),
            format!("{THUMB_VERSION} solo"),
        )
        .unwrap();
        assert_eq!(thumbs.generate(&src).unwrap(), Generated::NoCover);
        assert!(!thumbs.attempt_marker(&src.hash).exists());
        assert_eq!(thumbs.lookup(&src.hash, ThumbSize::Small), Cached::NoCover);
        // An older version's marker is retried.
        fs::remove_file(thumbs.marker(&src.hash)).unwrap();
        fs::write(thumbs.attempt_marker(&src.hash), "0").unwrap();
        assert_eq!(thumbs.generate(&src).unwrap(), Generated::Written);
        assert!(!thumbs.attempt_marker(&src.hash).exists());
    }

    #[test]
    fn read_errors_are_split_into_io_and_content() {
        use std::io::{Error as IoError, ErrorKind};
        let io = |kind| ReadError::from(IoError::new(kind, "x"));
        assert!(matches!(io(ErrorKind::PermissionDenied), ReadError::Io(_)));
        assert!(matches!(io(ErrorKind::TimedOut), ReadError::Io(_)));
        assert!(matches!(io(ErrorKind::InvalidData), ReadError::Bad(_)));
        assert!(matches!(io(ErrorKind::UnexpectedEof), ReadError::Bad(_)));
        let zip = ReadError::from(zip::result::ZipError::Io(IoError::other("x")));
        assert!(matches!(zip, ReadError::Io(_)));
        // An I/O error is returned and nothing is cached.
        let dir = tempfile::tempdir().unwrap();
        let thumbs = Thumbs::new(dir.path());
        let src = ThumbSource {
            hash: ContentHash([9; 32]),
            media_type: "application/pdf".into(),
            size: 1,
            path: dir.path().join("gone.pdf"),
        };
        assert!(thumbs.generate(&src).is_err());
        assert_eq!(thumbs.lookup(&src.hash, ThumbSize::Small), Cached::Unknown);
    }

    #[test]
    fn batch_counts_and_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let thumbs = Thumbs::new(dir.path());
        let img = encoded(50, 50, [1, 2, 3], ImageFormat::Png);
        let sources: Vec<ThumbSource> = (0..5)
            .map(|i| {
                let cbz = zip_bytes(&[(&format!("p{i}.png"), &img)]);
                source(
                    dir.path(),
                    &format!("{i}.cbz"),
                    &cbz,
                    "application/vnd.comicbook+zip",
                )
            })
            .collect();
        let seen = AtomicU64::new(0);
        let sink = |_: ThumbProgress| {
            seen.fetch_add(1, Ordering::Relaxed);
        };
        let report = thumbs.generate_all(&sources, &sink, &AtomicBool::new(false));
        assert_eq!(report.generated, 5);
        assert_eq!(seen.load(Ordering::Relaxed), 5);
        let again =
            thumbs.generate_all(&sources, &crate::scan::NoProgress, &AtomicBool::new(false));
        assert_eq!((again.generated, again.cached), (0, 5));
        thumbs.clear().unwrap();
        let cancelled =
            thumbs.generate_all(&sources, &crate::scan::NoProgress, &AtomicBool::new(true));
        assert!(cancelled.cancelled);
        assert_eq!(cancelled.generated, 0);
    }
}
