//! PDF covers through a page-render helper, with a fake helper
//! (`tests/support/fake_render.rs`) that draws, crashes, hangs or declines by file name.
//! PDFs are never parsed in this process: without a rendered page there is no cover.

use archivist_core::{
    thumbs::{Cached, Generated},
    ContentHash, RenderConfig, ThumbSize, ThumbSource, Thumbs,
};
use image::{GenericImageView, ImageFormat, Rgb, RgbImage};
use lopdf::{dictionary, Document, Object, Stream};
use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const FAKE_COLOR: [u8; 3] = [40, 160, 90];

fn fake(dir: &Path) -> RenderConfig {
    // The fake ignores the library, but the app only uses existing files.
    let lib = dir.join("pdfium.fake");
    fs::write(&lib, b"").unwrap();
    RenderConfig::new(env!("CARGO_BIN_EXE_archivist-fake-render"), lib)
}

/// A one-page PDF; with `image`, page 1 shows that colour as an embedded JPEG.
fn pdf(image: Option<[u8; 3]>, salt: &str) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let mut resources = lopdf::Dictionary::new();
    let mut content = b"BT /F1 24 Tf 72 700 Td (".to_vec();
    content.extend_from_slice(salt.as_bytes());
    content.extend_from_slice(b") Tj ET".as_slice());
    if let Some(color) = image {
        let mut jpeg = Cursor::new(Vec::new());
        RgbImage::from_pixel(200, 300, Rgb(color))
            .write_to(&mut jpeg, ImageFormat::Jpeg)
            .unwrap();
        let mut stream = Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => 200, "Height" => 300,
                "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "DCTDecode",
            },
            jpeg.into_inner(),
        );
        stream.allows_compression = false;
        let id = doc.add_object(stream);
        resources.set("XObject", dictionary! { "Im0" => id });
        content.extend_from_slice(b" q 200 0 0 300 0 0 cm /Im0 Do Q");
    }
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    resources.set("Font", dictionary! { "F1" => font });
    let content_id = doc.add_object(Stream::new(dictionary! {}, content));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

fn source(dir: &Path, name: &str, bytes: &[u8]) -> ThumbSource {
    let path = dir.join(name);
    fs::write(&path, bytes).unwrap();
    ThumbSource {
        hash: ContentHash::from(blake3::hash(bytes)),
        media_type: "application/pdf".into(),
        size: bytes.len() as u64,
        path,
    }
}

fn calls(src: &ThumbSource) -> usize {
    let mut path = src.path.as_os_str().to_owned();
    path.push(".calls");
    fs::read_to_string(PathBuf::from(path))
        .map(|t| t.lines().count())
        .unwrap_or(0)
}

fn shard_file(thumbs: &Thumbs, hash: &ContentHash, ext: &str) -> PathBuf {
    let hex = hash.to_hex();
    thumbs.dir().join(&hex[..2]).join(format!("{hex}.{ext}"))
}

fn center(path: &Path) -> [u8; 3] {
    let image = image::open(path).unwrap();
    let px = image.get_pixel(image.width() / 2, image.height() / 2);
    [px[0], px[1], px[2]]
}

fn close(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 12)
}

#[test]
fn a_rendered_page_is_the_cover_at_both_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let thumbs = Thumbs::new(&dir.path().join(".archivist")).with_renderer(Some(fake(dir.path())));
    // Rendering wins over an embedded image.
    let src = source(dir.path(), "page.pdf", &pdf(Some([200, 10, 10]), "a"));
    assert_eq!(thumbs.generate(&src).unwrap(), Generated::Written);
    let large = thumbs.path(&src.hash, ThumbSize::Large);
    let small = thumbs.path(&src.hash, ThumbSize::Small);
    assert_eq!(image::image_dimensions(&large).unwrap(), (362, 512));
    assert_eq!(image::image_dimensions(&small).unwrap(), (181, 256));
    assert!(close(center(&large), FAKE_COLOR));
    assert!(close(center(&small), FAKE_COLOR));
    assert_eq!(calls(&src), 1);
}

#[test]
fn a_crash_is_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let thumbs = Thumbs::new(&dir.path().join(".archivist")).with_renderer(Some(fake(dir.path())));

    // No cover (PDFs are not parsed in this process, so there is nothing to fall back
    // to, embedded image or not).
    for (name, salt) in [("crash-text.pdf", "b"), ("crash-image.pdf", "c")] {
        let image = name.contains("image").then_some([20, 20, 200]);
        let src = source(dir.path(), name, &pdf(image, salt));
        assert_eq!(thumbs.generate(&src).unwrap(), Generated::NoCover);
        assert_eq!(thumbs.lookup(&src.hash, ThumbSize::Small), Cached::NoCover);
        assert!(shard_file(&thumbs, &src.hash, "norender").exists());
        assert!(!shard_file(&thumbs, &src.hash, "attempt").exists());
        // Asked again (the "no cover" marker gone): the helper is not run again.
        fs::remove_file(shard_file(&thumbs, &src.hash, "none")).unwrap();
        assert_eq!(thumbs.generate(&src).unwrap(), Generated::NoCover);
        assert_eq!(calls(&src), 1);
    }
}

/// Review X6: a page that misses its time limit is not a crash. Nothing is cached, the
/// next try gets a longer limit, and it is never made permanent.
#[test]
fn a_hanging_helper_is_killed_at_the_timeout_and_tried_again_later() {
    let dir = tempfile::tempdir().unwrap();
    let config = fake(dir.path()).with_timeout(Duration::from_secs(1));
    let thumbs = Thumbs::new(&dir.path().join(".archivist")).with_renderer(Some(config));
    let src = source(dir.path(), "hang.pdf", &pdf(None, "d"));
    let started = Instant::now();
    let err = thumbs.generate(&src).unwrap_err();
    let took = started.elapsed();
    assert!(err.to_string().contains("within 1 s"), "{err}");
    assert!(took < Duration::from_secs(20), "took {took:?}");
    assert!(!shard_file(&thumbs, &src.hash, "norender").exists());
    assert!(!shard_file(&thumbs, &src.hash, "none").exists());
    assert!(shard_file(&thumbs, &src.hash, "slow").exists());
    assert_eq!(thumbs.lookup(&src.hash, ThumbSize::Small), Cached::Unknown);

    // The next try waits four times as long, and still caches nothing.
    let started = Instant::now();
    let err = thumbs.generate(&src).unwrap_err();
    assert!(err.to_string().contains("within 4 s"), "{err}");
    assert!(started.elapsed() >= Duration::from_secs(4));
    assert_eq!(thumbs.lookup(&src.hash, ThumbSize::Small), Cached::Unknown);
    assert_eq!(calls(&src), 2);
}

#[test]
fn declined_or_unavailable_rendering_leaves_no_crash_mark() {
    let dir = tempfile::tempdir().unwrap();
    let thumbs = Thumbs::new(&dir.path().join(".archivist")).with_renderer(Some(fake(dir.path())));
    for (name, salt) in [
        ("encrypted.pdf", "e"),
        ("garbage.pdf", "f"),
        ("nolib.pdf", "g"),
    ] {
        let src = source(dir.path(), name, &pdf(Some([200, 200, 0]), salt));
        assert_eq!(thumbs.generate(&src).unwrap(), Generated::NoCover, "{name}");
        assert!(
            !shard_file(&thumbs, &src.hash, "norender").exists(),
            "{name}"
        );
    }

    // A helper that is not there: no cover, and the file is tried again once a
    // renderer works.
    let gone = RenderConfig::new(dir.path().join("missing-helper"), dir.path().join("x"));
    let thumbs = Thumbs::new(&dir.path().join(".archivist")).with_renderer(Some(gone));
    let src = source(dir.path(), "text.pdf", &pdf(None, "h"));
    assert_eq!(thumbs.generate(&src).unwrap(), Generated::NoCover);
    let working = thumbs.clone().with_renderer(Some(fake(dir.path())));
    assert_eq!(working.lookup(&src.hash, ThumbSize::Small), Cached::Unknown);
}

#[test]
fn pdfs_seen_without_a_renderer_are_retried_with_one() {
    let dir = tempfile::tempdir().unwrap();
    let plain = Thumbs::new(&dir.path().join(".archivist"));
    let src = source(dir.path(), "text.pdf", &pdf(None, "i"));
    assert_eq!(plain.generate(&src).unwrap(), Generated::NoCover);
    assert_eq!(plain.lookup(&src.hash, ThumbSize::Small), Cached::NoCover);

    let rendering = plain.clone().with_renderer(Some(fake(dir.path())));
    assert_eq!(
        rendering.lookup(&src.hash, ThumbSize::Small),
        Cached::Unknown
    );
    let report = rendering.generate_all(
        std::slice::from_ref(&src),
        &archivist_core::NoProgress,
        &std::sync::atomic::AtomicBool::new(false),
    );
    assert_eq!(report.generated, 1, "{report:?}");
    assert!(close(
        center(&rendering.path(&src.hash, ThumbSize::Large)),
        FAKE_COLOR
    ));

    // A file the renderer has seen and declined keeps its "no cover".
    let enc = source(dir.path(), "encrypted.pdf", &pdf(None, "j"));
    assert_eq!(rendering.generate(&enc).unwrap(), Generated::NoCover);
    assert_eq!(
        rendering.lookup(&enc.hash, ThumbSize::Small),
        Cached::NoCover
    );
}

/// What the fake helper was told as `--max-bytes`, per start.
fn caps(src: &ThumbSource) -> Vec<String> {
    let mut path = src.path.as_os_str().to_owned();
    path.push(".calls");
    fs::read_to_string(PathBuf::from(path))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once("max-bytes=").map(|(_, v)| v.to_owned()))
        .collect()
}

/// A file of `len` bytes that starts like a PDF (the rest is zeros, never written),
/// with a made-up hash (hashing it would read it all).
fn big_source(dir: &Path, name: &str, len: u64, key: u8) -> ThumbSource {
    let path = dir.join(name);
    let mut file = fs::File::create(&path).unwrap();
    std::io::Write::write_all(&mut file, b"%PDF-1.4\n").unwrap();
    file.set_len(len).unwrap();
    ThumbSource {
        hash: ContentHash([key; 32]),
        media_type: "application/pdf".into(),
        size: len,
        path,
    }
}

const OVER_EXTRACTION_CAP: u64 = 200 * 1024 * 1024 + 1;

#[test]
fn covers_use_the_render_cap() {
    let dir = tempfile::tempdir().unwrap();
    let thumbs = Thumbs::new(&dir.path().join(".archivist")).with_renderer(Some(fake(dir.path())));
    let src = source(dir.path(), "page.pdf", &pdf(None, "k"));
    assert_eq!(thumbs.generate(&src).unwrap(), Generated::Written);
    assert_eq!(
        caps(&src),
        [archivist_core::thumbs::render::MAX_RENDER_PDF_BYTES.to_string()]
    );

    // At the cap: rendered. One byte over: not handed to the helper, so no cover.
    let bytes = pdf(Some([10, 120, 220]), "l");
    let len = bytes.len() as u64;
    let at = Thumbs::new(&dir.path().join("at"))
        .with_renderer(Some(fake(dir.path()).with_max_bytes(len)));
    let src = source(dir.path(), "at.pdf", &bytes);
    assert_eq!(at.generate(&src).unwrap(), Generated::Written);
    assert!(close(
        center(&at.path(&src.hash, ThumbSize::Large)),
        FAKE_COLOR
    ));
    assert_eq!(caps(&src), [len.to_string()]);

    let over = Thumbs::new(&dir.path().join("over"))
        .with_renderer(Some(fake(dir.path()).with_max_bytes(len - 1)));
    let src = source(dir.path(), "over.pdf", &bytes);
    assert_eq!(over.generate(&src).unwrap(), Generated::NoCover);
    assert_eq!(calls(&src), 0);
    assert!(!shard_file(&over, &src.hash, "norender").exists());
}

#[test]
fn pdfs_over_the_extraction_cap_get_a_rendered_cover() {
    let dir = tempfile::tempdir().unwrap();
    let src = big_source(dir.path(), "big.pdf", OVER_EXTRACTION_CAP, 1);
    // Without the renderer: no cover…
    let plain = Thumbs::new(&dir.path().join(".archivist"));
    assert_eq!(plain.generate(&src).unwrap(), Generated::NoCover);
    // …with it, page 1 drawn by the helper.
    let rendering = plain.with_renderer(Some(fake(dir.path())));
    assert_eq!(rendering.generate(&src).unwrap(), Generated::Written);
    assert!(close(
        center(&rendering.path(&src.hash, ThumbSize::Large)),
        FAKE_COLOR
    ));
    assert_eq!(calls(&src), 1);
}

#[test]
fn a_crash_on_a_large_pdf_is_still_marked() {
    let dir = tempfile::tempdir().unwrap();
    let thumbs = Thumbs::new(&dir.path().join(".archivist")).with_renderer(Some(fake(dir.path())));
    let src = big_source(dir.path(), "crash-big.pdf", OVER_EXTRACTION_CAP, 2);
    // Crashed: no cover, marked, and
    // the attempt marker is gone.
    assert_eq!(thumbs.generate(&src).unwrap(), Generated::NoCover);
    assert!(shard_file(&thumbs, &src.hash, "norender").exists());
    assert!(!shard_file(&thumbs, &src.hash, "attempt").exists());
    fs::remove_file(shard_file(&thumbs, &src.hash, "none")).unwrap();
    assert_eq!(thumbs.generate(&src).unwrap(), Generated::NoCover);
    assert_eq!(calls(&src), 1, "not run again");
}

#[test]
fn deeply_nested_pdfs_are_left_to_the_helper() {
    let dir = tempfile::tempdir().unwrap();
    let thumbs = Thumbs::new(&dir.path().join(".archivist")).with_renderer(Some(fake(dir.path())));
    let mut bytes = b"%PDF-1.4\n1 0 obj\n".to_vec();
    bytes.extend(std::iter::repeat_n(b'[', 100_000));
    let src = source(dir.path(), "deep.pdf", &bytes);
    assert_eq!(thumbs.generate(&src).unwrap(), Generated::Written);
    assert_eq!(calls(&src), 1);
}
