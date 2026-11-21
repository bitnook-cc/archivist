//! The real renderer: this helper with the PDFium library named by `ARCHIVIST_PDFIUM`
//! (`scripts/fetch-pdfium.sh` puts it in `app/src-tauri/resources/pdfium/`). Without
//! that variable the tests only say they were skipped, so `cargo test` works on a
//! machine without PDFium; CI sets it after fetching.

use archivist_core::{
    thumbs::{Cached, Generated},
    ContentHash, RenderConfig, ThumbSize, ThumbSource, Thumbs,
};
use lopdf::{dictionary, Document, Object, Stream};
use std::{fs, path::PathBuf, process::Command};

const HELPER: &str = env!("CARGO_BIN_EXE_archivist-render");

fn pdfium() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("ARCHIVIST_PDFIUM").filter(|v| !v.is_empty())?);
    assert!(
        path.is_file(),
        "ARCHIVIST_PDFIUM={} is not a file",
        path.display()
    );
    Some(path)
}

/// An A4 page with only text on it (a standard font, no images).
fn text_pdf() -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica-Bold",
    });
    let content = doc.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 96 Tf 60 600 Td (Archivist) Tj 0 -140 Td (Cover) Tj ET".to_vec(),
    ));
    let page = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1,
        }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

/// Share of pixels that are clearly not white.
fn ink(path: &std::path::Path) -> f64 {
    let image = image::open(path).unwrap().to_luma8();
    let dark = image.pixels().filter(|p| p[0] < 128).count();
    dark as f64 / (image.width() * image.height()) as f64
}

#[test]
fn the_helper_draws_page_one_of_a_text_pdf() {
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("text.pdf");
    fs::write(&input, text_pdf()).unwrap();
    let output = dir.path().join("page.png");
    let status = Command::new(HELPER)
        .arg("--pdfium")
        .arg(&lib)
        .arg("--input")
        .arg(&input)
        .arg("--output")
        .arg(&output)
        .args(["--size", "512"])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    assert_eq!(image::image_dimensions(&output).unwrap(), (362, 512));
    let ink = ink(&output);
    assert!(ink > 0.01 && ink < 0.5, "ink share {ink}");

    // Not a PDF: declined (5), not a crash.
    let junk = dir.path().join("junk.pdf");
    fs::write(&junk, b"%PDF-1.4 nothing here").unwrap();
    let status = Command::new(HELPER)
        .arg("--pdfium")
        .arg(&lib)
        .arg("--input")
        .arg(&junk)
        .arg("--output")
        .arg(dir.path().join("junk.png"))
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(5));
}

#[test]
fn text_pdfs_get_a_rendered_cover_through_core() {
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let bytes = text_pdf();
    let path = dir.path().join("book.pdf");
    fs::write(&path, &bytes).unwrap();
    let source = ThumbSource {
        // Any key will do for the cache.
        hash: ContentHash([5; 32]),
        media_type: "application/pdf".into(),
        size: bytes.len() as u64,
        path,
    };
    let thumbs = Thumbs::new(&dir.path().join(".archivist"));
    // Without the renderer a text-only PDF has no cover ...
    assert_eq!(thumbs.generate(&source).unwrap(), Generated::NoCover);
    // ... and with it, page 1 is the cover.
    let thumbs = thumbs.with_renderer(Some(RenderConfig::new(HELPER, lib)));
    assert_eq!(
        thumbs.lookup(&source.hash, ThumbSize::Small),
        Cached::Unknown
    );
    assert_eq!(thumbs.generate(&source).unwrap(), Generated::Written);
    let large = thumbs.path(&source.hash, ThumbSize::Large);
    let small = thumbs.path(&source.hash, ThumbSize::Small);
    assert_eq!(image::image_dimensions(&large).unwrap(), (362, 512));
    assert_eq!(image::image_dimensions(&small).unwrap(), (181, 256));
    assert!(ink(&large) > 0.01);
}

/// `pages` A4 pages, each with its number in large text.
fn text_pdf_pages(pages: usize) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica-Bold",
    });
    let kids: Vec<Object> = (1..=pages)
        .map(|n| {
            let content = doc.add_object(Stream::new(
                dictionary! {},
                format!("BT /F1 200 Tf 120 400 Td ({n}) Tj ET").into_bytes(),
            ));
            doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Contents" => content,
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
                "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            })
            .into()
        })
        .collect();
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => kids, "Count" => pages as i64,
        }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

#[test]
fn the_reader_draws_pages_through_the_serve_mode() {
    use archivist_core::reader::{PdfBook, ReaderError};
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("three.pdf");
    fs::write(&path, text_pdf_pages(3)).unwrap();
    let book = PdfBook::open(
        &RenderConfig::new(HELPER, lib),
        &path,
        std::time::Duration::from_secs(60),
    )
    .unwrap();
    assert_eq!(book.page_count(), 3);
    assert_eq!(book.info().sizes[0], [595.0, 842.0]);
    for (n, width) in [(0, 800), (2, 1200), (1, 300)] {
        let page = book.page(n, width).unwrap();
        let image = image::load_from_memory_with_format(&page.bytes, image::ImageFormat::Jpeg)
            .unwrap()
            .to_luma8();
        assert_eq!((image.width(), image.height()), (page.width, page.height));
        assert_eq!(page.width, width);
        assert_eq!(page.height, (width as f32 * 842.0 / 595.0).round() as u32);
        let dark = image.pixels().filter(|p| p[0] < 128).count();
        assert!(dark > 100, "page {n} has its number on it");
    }
    assert!(matches!(book.page(3, 800), Err(ReaderError::OutOfRange(3))));
    assert!(book.helper_running());
}

#[test]
fn serve_mode_answers_the_line_protocol() {
    use std::io::{BufRead, BufReader, Read, Write};
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("two.pdf");
    fs::write(&input, text_pdf_pages(2)).unwrap();
    let mut child = Command::new(HELPER)
        .arg("--pdfium")
        .arg(&lib)
        .arg("--serve")
        .arg("--input")
        .arg(&input)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    let hello: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(hello["ok"], true);
    assert_eq!(hello["pages"], 2);
    let mut ask = |request: &str| -> serde_json::Value {
        writeln!(stdin, "{request}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let header: serde_json::Value = serde_json::from_str(&line).unwrap();
        if let Some(len) = header["len"].as_u64() {
            let mut body = vec![0; len as usize];
            out.read_exact(&mut body).unwrap();
            assert!(body.starts_with(&[0xFF, 0xD8]), "a JPEG");
        }
        header
    };
    assert_eq!(ask(r#"{"op":"count"}"#)["pages"], 2);
    let page = ask(r#"{"op":"render","page":1,"width":640}"#);
    assert_eq!(page["ok"], true);
    assert_eq!(page["width"], 640);
    assert_eq!(
        ask(r#"{"op":"render","page":2,"width":640}"#)["error"],
        "out-of-range"
    );
    assert_eq!(ask(r#"{"op":"render","page":0}"#)["error"], "bad-request");
    assert_eq!(ask("not json")["error"], "bad-request");
    drop(ask);
    writeln!(stdin, r#"{{"op":"quit"}}"#).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(0));
}
