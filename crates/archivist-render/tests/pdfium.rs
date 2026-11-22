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

/// Writes a PDF to `path` without holding it in memory: an unreferenced stream of
/// `pad` zero bytes first (so everything a page needs lies past it), then `pages` A4
/// pages, each showing `scan` (a JPEG of `w` × `h` pixels, its own copy per page)
/// over the whole page with the page number on top. Returns the file size.
fn write_pdf(
    path: &std::path::Path,
    pages: usize,
    scan: Option<(&[u8], u32, u32)>,
    pad: u64,
) -> u64 {
    use std::io::Write;
    struct Counting<W: Write> {
        inner: W,
        at: u64,
    }
    impl<W: Write> Write for Counting<W> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let n = self.inner.write(buf)?;
            self.at += n as u64;
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.inner.flush()
        }
    }
    let file = fs::File::create(path).unwrap();
    let mut out = Counting {
        inner: std::io::BufWriter::with_capacity(1 << 20, file),
        at: 0,
    };
    let mut offsets: Vec<(u32, u64)> = Vec::new();
    out.write_all(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n").unwrap();
    // Objects: 1 catalog, 2 pages, 3 font, 4 padding, then per page: page, content
    // and (with a scan) image.
    let per_page = if scan.is_some() { 3 } else { 2 };
    let first = 5u32;
    offsets.push((4, out.at));
    write!(out, "4 0 obj\n<< /Length {pad} >>\nstream\n").unwrap();
    let zeros = vec![0u8; 1 << 20];
    let mut left = pad;
    while left > 0 {
        let n = left.min(zeros.len() as u64) as usize;
        out.write_all(&zeros[..n]).unwrap();
        left -= n as u64;
    }
    out.write_all(b"\nendstream\nendobj\n").unwrap();
    let mut kids = String::new();
    for p in 0..pages {
        let page = first + p as u32 * per_page;
        let (content, image) = (page + 1, page + 2);
        kids += &format!("{page} 0 R ");
        offsets.push((page, out.at));
        let xobject = if scan.is_some() {
            format!("/XObject << /Im0 {image} 0 R >>")
        } else {
            String::new()
        };
        write!(
            out,
            "{page} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] \
             /Resources << /Font << /F1 3 0 R >> {xobject} >> /Contents {content} 0 R >>\nendobj\n"
        )
        .unwrap();
        let draw = if scan.is_some() {
            "q 595 0 0 842 0 0 cm /Im0 Do Q "
        } else {
            ""
        };
        let text = format!("{draw}BT /F1 160 Tf 150 360 Td ({}) Tj ET", p + 1);
        offsets.push((content, out.at));
        write!(
            out,
            "{content} 0 obj\n<< /Length {} >>\nstream\n{text}\nendstream\nendobj\n",
            text.len()
        )
        .unwrap();
        if let Some((jpeg, w, h)) = scan {
            offsets.push((image, out.at));
            write!(
                out,
                "{image} 0 obj\n<< /Type /XObject /Subtype /Image /Width {w} /Height {h} \
                 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
                jpeg.len()
            )
            .unwrap();
            out.write_all(jpeg).unwrap();
            out.write_all(b"\nendstream\nendobj\n").unwrap();
        }
    }
    offsets.push((1, out.at));
    out.write_all(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n")
        .unwrap();
    offsets.push((2, out.at));
    write!(
        out,
        "2 0 obj\n<< /Type /Pages /Kids [{kids}] /Count {pages} >>\nendobj\n"
    )
    .unwrap();
    offsets.push((3, out.at));
    out.write_all(
        b"3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>\nendobj\n",
    )
    .unwrap();
    offsets.sort();
    let size = offsets.last().unwrap().0 + 1;
    let xref = out.at;
    // Entries are 20 bytes: "nnnnnnnnnn ggggg n" and a space-newline end of line.
    writeln!(out, "xref\n0 {size}\n0000000000 65535 f ").unwrap();
    for (_, at) in &offsets {
        writeln!(out, "{at:010} 00000 n ").unwrap();
    }
    write!(
        out,
        "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    )
    .unwrap();
    out.flush().unwrap();
    out.at
}

/// A scan-like JPEG of `w` × `h` (paper tone, grain, a few dark bands of "text").
fn scan_jpeg(w: u32, h: u32, quality: u8) -> Vec<u8> {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let image = image::RgbImage::from_fn(w, h, |x, y| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let grain = (seed % 40) as u8;
        let ink = (y / 40) % 3 == 0 && (x / 25) % 7 != 0;
        let v = if ink { 30 + grain } else { 215 + grain };
        image::Rgb([v, v.saturating_sub(4), v.saturating_sub(12)])
    });
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode_image(&image)
        .unwrap();
    out
}

#[test]
fn pdfs_over_200_mb_open_in_the_reader_and_get_a_cover() {
    use archivist_core::reader::PdfBook;
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let jpeg = scan_jpeg(600, 849, 80);
    // The writer's cross-reference table is right (checked on a small copy: every
    // offset names its object), so PDFium is not merely repairing the file.
    let small = dir.path().join("small.pdf");
    write_pdf(&small, 3, Some((&jpeg, 600, 849)), 1000);
    let bytes = fs::read(&small).unwrap();
    let xref = bytes.windows(6).rposition(|w| w == b"\nxref\n").unwrap() + 1;
    let table = String::from_utf8(bytes[xref..].to_vec()).unwrap();
    for (n, entry) in table
        .lines()
        .skip(3)
        .take_while(|l| l.ends_with(" n "))
        .enumerate()
    {
        let at: usize = entry[..10].parse().unwrap();
        let object = format!("{} 0 obj", n + 1);
        assert!(bytes[at..].starts_with(object.as_bytes()), "{object}");
    }
    assert_eq!(Document::load_mem(&bytes).unwrap().get_pages().len(), 3);

    let path = dir.path().join("big.pdf");
    let started = std::time::Instant::now();
    let size = write_pdf(&path, 3, Some((&jpeg, 600, 849)), 210 * 1024 * 1024);
    eprintln!("wrote {size} bytes in {:?}", started.elapsed());
    assert!(size > 200 * 1024 * 1024);

    let config = RenderConfig::new(HELPER, &lib);
    let started = std::time::Instant::now();
    let book = PdfBook::open(&config, &path, std::time::Duration::from_secs(60)).unwrap();
    eprintln!("opened in {:?}", started.elapsed());
    assert_eq!(book.page_count(), 3);
    for n in 0..3 {
        let started = std::time::Instant::now();
        let page = book.page(n, 1280).unwrap();
        eprintln!("page {n} at 1280 px in {:?}", started.elapsed());
        let image = image::load_from_memory_with_format(&page.bytes, image::ImageFormat::Jpeg)
            .unwrap()
            .to_luma8();
        assert_eq!(page.width, 1280);
        let dark = image.pixels().filter(|p| p[0] < 100).count();
        assert!(dark > 1000, "page {n} shows its scan");
    }
    drop(book);

    // Covers: PDFium draws page 1 (the old in-process cap of 200 MB is gone).
    let source = ThumbSource {
        hash: ContentHash([6; 32]),
        media_type: "application/pdf".into(),
        size,
        path,
    };
    let plain = Thumbs::new(&dir.path().join(".archivist"));
    assert_eq!(plain.generate(&source).unwrap(), Generated::NoCover);
    let thumbs = plain.with_renderer(Some(config));
    let started = std::time::Instant::now();
    assert_eq!(thumbs.generate(&source).unwrap(), Generated::Written);
    eprintln!("cover in {:?}", started.elapsed());
    let large = thumbs.path(&source.hash, ThumbSize::Large);
    assert_eq!(image::image_dimensions(&large).unwrap(), (362, 512));
    assert!(ink(&large) > 0.05);
}

/// Timings for a large scanned PDF (about 1 GB: A4 pages scanned at 600 dpi, one
/// JPEG each) and for one very large page (A4 at 1200 dpi). Slow to generate; run
/// with `cargo test --release -p archivist-render --test pdfium -- --ignored --nocapture`.
#[test]
#[ignore]
fn timing_a_1_gb_scanned_pdf() {
    use archivist_core::reader::PdfBook;
    use std::time::{Duration, Instant};
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let config = RenderConfig::new(HELPER, &lib);
    let time = |what: &str, f: &mut dyn FnMut()| {
        let started = Instant::now();
        f();
        let took = started.elapsed();
        eprintln!("{what}: {took:.2?}");
        took
    };

    let (w, h) = (4960, 7016);
    let jpeg = scan_jpeg(w, h, 85);
    let pages = (1_000_000_000 / jpeg.len()).clamp(1, 1000);
    eprintln!("scan page JPEG: {} bytes, {pages} pages", jpeg.len());
    let path = dir.path().join("scan-1gb.pdf");
    let mut size = 0;
    time("write", &mut || {
        size = write_pdf(&path, pages, Some((&jpeg, w, h)), 0)
    });
    eprintln!("file: {size} bytes");
    let mut book = None;
    time("open (hello)", &mut || {
        book = Some(PdfBook::open(&config, &path, Duration::from_secs(60)).unwrap())
    });
    let book = book.unwrap();
    let mut slowest = Duration::ZERO;
    for (n, width) in [
        (0, 1280),
        (0, 2560),
        (1, 4096),
        (pages / 2, 1280),
        (pages - 1, 2560),
    ] {
        let took = time(&format!("page {n} at {width} px"), &mut || {
            book.page(n, width).unwrap();
        });
        slowest = slowest.max(took);
    }
    drop(book);
    let source = ThumbSource {
        hash: ContentHash([8; 32]),
        media_type: "application/pdf".into(),
        size,
        path,
    };
    let thumbs = Thumbs::new(&dir.path().join(".archivist")).with_renderer(Some(config.clone()));
    time("cover (512 px)", &mut || {
        assert_eq!(thumbs.generate(&source).unwrap(), Generated::Written);
    });
    // A damaged cross-reference table (startxref past the end): PDFium rebuilds it by
    // reading the whole file, the slowest a document gets to open.
    {
        use std::io::{Read, Seek, SeekFrom, Write};
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&source.path)
            .unwrap();
        let mut tail = vec![0; 64];
        file.seek(SeekFrom::End(-64)).unwrap();
        file.read_exact(&mut tail).unwrap();
        let start = tail.windows(10).position(|w| w == b"startxref\n").unwrap() + 10;
        let digits = tail[start..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        file.seek(SeekFrom::End(start as i64 - 64)).unwrap();
        file.write_all("9".repeat(digits).as_bytes()).unwrap();
    }
    time("open with a damaged xref (hello)", &mut || {
        let book = PdfBook::open(&config, &source.path, Duration::from_secs(60)).unwrap();
        assert_eq!(book.page_count(), pages);
    });

    let (w, h) = (9921, 14031);
    let huge = scan_jpeg(w, h, 85);
    let path = dir.path().join("huge-page.pdf");
    write_pdf(&path, 1, Some((&huge, w, h)), 0);
    eprintln!("1200 dpi page JPEG: {} bytes", huge.len());
    let book = PdfBook::open(&config, &path, Duration::from_secs(60)).unwrap();
    for width in [1280, 4096] {
        let took = time(&format!("1200 dpi page at {width} px"), &mut || {
            book.page(0, width).unwrap();
        });
        slowest = slowest.max(took);
    }
    assert!(
        slowest < archivist_core::thumbs::render::DEFAULT_TIMEOUT,
        "slowest page {slowest:?}"
    );
}

/// [`text_pdf`] with a document information dictionary.
fn text_pdf_with_info(title: &str, author: &str) -> Vec<u8> {
    let mut doc = Document::load_mem(&text_pdf()).unwrap();
    let info = doc.add_object(dictionary! {
        "Title" => Object::string_literal(title),
        "Author" => Object::string_literal(author),
    });
    doc.trailer.set("Info", info);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

fn info(lib: &std::path::Path, input: &std::path::Path, text: usize) -> std::process::Output {
    Command::new(HELPER)
        .arg("--pdfium")
        .arg(lib)
        .arg("--info")
        .arg("--input")
        .arg(input)
        .args(["--text-chars", &text.to_string(), "--timeout", "15"])
        .output()
        .unwrap()
}

/// Reviews X2, X3: PDF details and text excerpts come from PDFium in the helper; the
/// hostile PDFs that aborted the app through its in-process parser only get an answer
/// (or end the helper).
#[test]
fn info_mode_reads_details_and_text_and_survives_hostile_pdfs() {
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("book.pdf");
    fs::write(&input, text_pdf_with_info("Player's Handbook", "Someone")).unwrap();
    let out = info(&lib, &input, 100);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let answer: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(answer["pages"], 1);
    assert_eq!(answer["title"], "Player's Handbook");
    assert_eq!(answer["author"], "Someone");
    let text = answer["text"].as_str().unwrap();
    assert!(text.contains("Archivist"), "{text:?}");
    // No text asked for: none given.
    let out = info(&lib, &input, 0);
    let answer: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(answer.get("text").is_none(), "{answer}");

    // `/W [1099511627776 0 0]` in a 150-byte xref stream; 100 000 nested arrays.
    let mut wide = b"%PDF-1.5\n".to_vec();
    let at = wide.len();
    wide.extend_from_slice(
        b"1 0 obj\n<< /Type /XRef /Size 2 /W [1099511627776 0 0] /Root 1 0 R /Length 0 >>\n\
          stream\n\nendstream\nendobj\n",
    );
    wide.extend_from_slice(format!("startxref\n{at}\n%%EOF\n").as_bytes());
    let mut nested = b"%PDF-1.4\n1 0 obj\n".to_vec();
    nested.extend(std::iter::repeat_n(b'[', 100_000));
    nested.extend(std::iter::repeat_n(b']', 100_000));
    nested.extend(b"\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n");
    for (name, bytes) in [("wide.pdf", wide), ("nested.pdf", nested)] {
        let path = dir.path().join(name);
        fs::write(&path, bytes).unwrap();
        let out = info(&lib, &path, 100);
        // Declined (5) or answered: either way this test process is still here.
        assert!(
            matches!(out.status.code(), Some(0 | 5)),
            "{name}: {:?}",
            out.status
        );
    }
}

#[test]
fn analysis_reads_pdf_details_through_the_helper() {
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("handbook.pdf"),
        text_pdf_with_info("Player's Handbook", "Someone"),
    )
    .unwrap();
    let mut library = archivist_core::Library::create(dir.path(), "T", "ttrpg").unwrap();
    library.set_renderer(Some(RenderConfig::new(HELPER, lib)));
    let cancel = std::sync::atomic::AtomicBool::new(false);
    library.scan(&archivist_core::NoProgress, &cancel).unwrap();
    let report = library
        .analyze(&archivist_core::NoProgress, &cancel)
        .unwrap();
    assert!(
        report.extract.errors.is_empty(),
        "{:?}",
        report.extract.errors
    );
    let items = library
        .catalog()
        .items_query(&archivist_core::ItemFilter::default(), None, 10)
        .unwrap();
    let detail = library
        .catalog()
        .item_get(&items.items[0].uid)
        .unwrap()
        .unwrap();
    let get = |key: &str| {
        detail
            .signals
            .iter()
            .find(|s| s.source == "pdfinfo" && s.key == key)
            .map(|s| s.value.clone())
    };
    assert_eq!(get("title").as_deref(), Some("Player's Handbook"));
    assert_eq!(get("page_count").as_deref(), Some("1"));
}

/// [`text_pdf_pages`] with page labels `i`, `ii`, then `195`, `196`, … and an outline:
/// "Chapter 1" → page 0 (with "Section 1.1" → page 1 under it, through a GoTo action),
/// "Chapter 2" → page 2. With `looping`, Chapter 2's `/Next` points back at Chapter 1.
fn labelled_pdf(pages: usize, looping: bool) -> Vec<u8> {
    let mut doc = Document::load_mem(&text_pdf_pages(pages)).unwrap();
    let ids: Vec<_> = doc.get_pages().values().copied().collect();
    let outlines = doc.new_object_id();
    let (ch1, sec, ch2) = (
        doc.new_object_id(),
        doc.new_object_id(),
        doc.new_object_id(),
    );
    let fit = |page: lopdf::ObjectId| Object::Array(vec![page.into(), "Fit".into()]);
    doc.objects.insert(
        outlines,
        Object::Dictionary(dictionary! {
            "Type" => "Outlines", "First" => ch1, "Last" => ch2, "Count" => 3,
        }),
    );
    doc.objects.insert(
        ch1,
        Object::Dictionary(dictionary! {
            "Title" => Object::string_literal("Chapter 1"), "Parent" => outlines,
            "Next" => ch2, "First" => sec, "Last" => sec, "Count" => 1,
            "Dest" => fit(ids[0]),
        }),
    );
    doc.objects.insert(
        sec,
        Object::Dictionary(dictionary! {
            "Title" => Object::string_literal("Section 1.1"), "Parent" => ch1,
            "A" => dictionary! { "S" => "GoTo", "D" => fit(ids[1]) },
        }),
    );
    let mut chapter2 = dictionary! {
        "Title" => Object::string_literal("Chapter 2"), "Parent" => outlines,
        "Prev" => ch1, "Dest" => fit(ids[2]),
    };
    if looping {
        chapter2.set("Next", ch1);
    }
    doc.objects.insert(ch2, Object::Dictionary(chapter2));
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    let catalog = doc.get_object_mut(root).unwrap().as_dict_mut().unwrap();
    catalog.set("Outlines", outlines);
    catalog.set(
        "PageLabels",
        dictionary! { "Nums" => vec![
            0.into(), dictionary! { "S" => "r" }.into(),
            2.into(), dictionary! { "S" => "D", "St" => 195 }.into(),
        ] },
    );
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

fn text_mode(lib: &std::path::Path, input: &std::path::Path) -> std::process::Output {
    Command::new(HELPER)
        .arg("--pdfium")
        .arg(lib)
        .arg("--text")
        .arg("--input")
        .arg(input)
        .args(["--timeout", "15"])
        .output()
        .unwrap()
}

fn json_lines(out: &std::process::Output) -> Vec<serde_json::Value> {
    String::from_utf8(out.stdout.clone())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn text_mode_streams_pages_labels_and_the_outline() {
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("book.pdf");
    fs::write(&input, labelled_pdf(4, false)).unwrap();
    let out = text_mode(&lib, &input);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let lines = json_lines(&out);
    assert_eq!(lines.len(), 1 + 4 + 1, "{lines:?}");
    assert_eq!(lines[0]["pages"], 4);
    assert_eq!(lines[0]["labels"], true);
    let labels: Vec<_> = lines[1..5].iter().map(|l| l["label"].clone()).collect();
    assert_eq!(labels, ["i", "ii", "195", "196"]);
    for (n, line) in lines[1..5].iter().enumerate() {
        assert_eq!(line["page"], n);
        let text = line["text"].as_str().unwrap();
        assert_eq!(text.trim(), (n + 1).to_string(), "{line}");
        assert_eq!(line["chars"], text.chars().count());
        assert!(text
            .chars()
            .all(|c| !c.is_control() || c == '\n' || c == '\t'));
    }
    let outline = &lines[5]["outline"];
    assert_eq!(
        outline,
        &serde_json::json!([
            { "title": "Chapter 1", "depth": 0, "page": 0 },
            { "title": "Section 1.1", "depth": 1, "page": 1 },
            { "title": "Chapter 2", "depth": 0, "page": 2 },
        ])
    );

    // Without labels or bookmarks: no label fields, an empty outline.
    let plain = dir.path().join("plain.pdf");
    fs::write(&plain, text_pdf_pages(2)).unwrap();
    let out = text_mode(&lib, &plain);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let lines = json_lines(&out);
    assert_eq!(lines[0]["labels"], false);
    assert!(lines[1].get("label").is_none(), "{}", lines[1]);
    assert_eq!(lines[3]["outline"], serde_json::json!([]));

    // Through core: the same, with the pages to the callback.
    let config = RenderConfig::new(HELPER, &lib);
    let mut pages = Vec::new();
    let outcome = archivist_core::thumbs::render::pdf_text(
        &config,
        &input,
        std::time::Duration::from_secs(15),
        |page| {
            pages.push(page);
            std::ops::ControlFlow::Continue(())
        },
    );
    let archivist_core::thumbs::render::TextOutcome::Done(text) = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(text.header.pages, 4);
    assert_eq!(text.outline.len(), 3);
    assert_eq!(pages[2].label.as_deref(), Some("195"));
}

#[test]
fn the_reader_gets_the_outline_from_the_serve_helper() {
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("book.pdf");
    fs::write(&input, labelled_pdf(4, false)).unwrap();
    let config = RenderConfig::new(HELPER, &lib);
    let book =
        archivist_core::reader::PdfBook::open(&config, &input, std::time::Duration::from_secs(60))
            .unwrap();
    let outline: Vec<(String, u32, Option<usize>)> = book
        .outline()
        .unwrap()
        .into_iter()
        .map(|i| (i.title, i.depth, i.page))
        .collect();
    assert_eq!(
        outline,
        [
            ("Chapter 1".to_owned(), 0, Some(0)),
            ("Section 1.1".to_owned(), 1, Some(1)),
            ("Chapter 2".to_owned(), 0, Some(2)),
        ]
    );
    // A looping bookmark list stays bounded; a document without one has none.
    let looping = dir.path().join("loop.pdf");
    fs::write(&looping, labelled_pdf(3, true)).unwrap();
    let book = archivist_core::reader::PdfBook::open(
        &config,
        &looping,
        std::time::Duration::from_secs(60),
    )
    .unwrap();
    let outline = book.outline().unwrap();
    assert!(!outline.is_empty() && outline.len() <= 5_000);
    let plain = dir.path().join("plain.pdf");
    fs::write(&plain, text_pdf_pages(2)).unwrap();
    let book =
        archivist_core::reader::PdfBook::open(&config, &plain, std::time::Duration::from_secs(60))
            .unwrap();
    assert!(book.outline().unwrap().is_empty());
}

#[test]
fn text_mode_survives_hostile_pdfs() {
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    // A bookmark list that loops: bounded by the outline caps (or PDFium's own guard).
    let looping = dir.path().join("loop.pdf");
    fs::write(&looping, labelled_pdf(3, true)).unwrap();
    let out = text_mode(&lib, &looping);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let lines = json_lines(&out);
    let outline = lines.last().unwrap()["outline"].as_array().unwrap();
    assert!(!outline.is_empty() && outline.len() <= 10_000);

    // Not a PDF: declined (5); the parser bombs of `--info` answer or decline.
    let junk = dir.path().join("junk.pdf");
    fs::write(&junk, b"%PDF-1.4 nothing here").unwrap();
    assert_eq!(text_mode(&lib, &junk).status.code(), Some(5));
    let mut nested = b"%PDF-1.4\n1 0 obj\n".to_vec();
    nested.extend(std::iter::repeat_n(b'[', 100_000));
    nested.extend(std::iter::repeat_n(b']', 100_000));
    nested.extend(b"\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n");
    let path = dir.path().join("nested.pdf");
    fs::write(&path, nested).unwrap();
    let out = text_mode(&lib, &path);
    assert!(matches!(out.status.code(), Some(0 | 5)), "{:?}", out.status);
}

/// Two A4 pages of text for page searches: page 0 a heading; page 1 two lines, the
/// first near the top of the page, with "grapple" in several cases and forms. With
/// `rotate`, page 1 is shown turned by 90°.
fn search_pdf(rotate: bool) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let texts = [
        "BT /F1 36 Tf 72 700 Td (Combat) Tj ET",
        "BT /F1 24 Tf 72 760 Td (A grapple is a special attack.) Tj \
         0 -40 Td (Grappled creatures; GRAPPLE again.) Tj ET",
    ];
    let kids: Vec<Object> = texts
        .iter()
        .enumerate()
        .map(|(n, text)| {
            let content = doc.add_object(Stream::new(dictionary! {}, text.as_bytes().to_vec()));
            let mut page = dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Contents" => content,
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
                "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            };
            if rotate && n == 1 {
                page.set("Rotate", 90);
            }
            doc.add_object(page).into()
        })
        .collect();
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 2 }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

/// A `--serve` helper on a PDF: `ask` sends a request line and returns the answer.
struct Served {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    out: std::io::BufReader<std::process::ChildStdout>,
}

impl Served {
    fn start(lib: &std::path::Path, input: &std::path::Path) -> (Served, serde_json::Value) {
        use std::io::BufRead;
        let mut child = Command::new(HELPER)
            .arg("--pdfium")
            .arg(lib)
            .arg("--serve")
            .arg("--input")
            .arg(input)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let hello = serde_json::from_str(&line).unwrap();
        (Served { child, stdin, out }, hello)
    }

    fn ask(&mut self, request: &str) -> serde_json::Value {
        use std::io::{BufRead, Write};
        writeln!(self.stdin, "{request}").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn quit(mut self) -> Option<i32> {
        use std::io::Write;
        writeln!(self.stdin, r#"{{"op":"quit"}}"#).unwrap();
        self.child.wait().unwrap().code()
    }
}

fn first_rect(m: &serde_json::Value) -> Vec<f64> {
    m["rects"][0]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect()
}

#[test]
fn serve_mode_finds_words_on_one_page() {
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("search.pdf");
    fs::write(&input, search_pdf(false)).unwrap();
    let (mut served, hello) = Served::start(&lib, &input);
    assert_eq!(hello["protocol"], 6);

    // Whole words, any case, in reading order: "grapple" and "GRAPPLE", not "Grappled".
    let found = served.ask(r#"{"op":"find","page":1,"terms":["grapple"]}"#);
    assert_eq!(found["ok"], true, "{found}");
    assert_eq!(found["page"], 1);
    assert_eq!(found["truncated"], false);
    let matches = found["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 2, "{found}");
    let (first, second) = (first_rect(&matches[0]), first_rect(&matches[1]));
    for r in [&first, &second] {
        assert!(r.iter().all(|v| (0.0..=1.0).contains(v)), "{r:?}");
        assert!(r[2] > r[0] && r[3] > r[1], "{r:?}");
    }
    // The first line is near the top (y = 760 of 842 points), past "A " at x = 72.
    assert!(first[1] > 0.05 && first[3] < 0.15, "{first:?}");
    assert!(first[0] > 72.0 / 595.0, "{first:?}");
    assert!(second[1] > first[3], "the second line is lower: {second:?}");
    // A phrase; several terms are told apart by index.
    let found = served.ask(r#"{"op":"find","page":1,"terms":["nothing here","special attack"]}"#);
    let matches = found["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1, "{found}");
    assert_eq!(matches[0]["term"], 1);
    // A part of a word (four or more characters) is found when no whole word is.
    let found = served.ask(r#"{"op":"find","page":1,"terms":["rapp"]}"#);
    assert_eq!(found["matches"].as_array().unwrap().len(), 3, "{found}");
    // Another page has its own text.
    let found = served.ask(r#"{"op":"find","page":0,"terms":["grapple","combat"]}"#);
    let matches = found["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1, "{found}");
    assert_eq!(matches[0]["term"], 1);
    assert_eq!(served.quit(), Some(0));
}

#[test]
fn serve_mode_find_is_bounded() {
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("search.pdf");
    fs::write(&input, search_pdf(false)).unwrap();
    let (mut served, _) = Served::start(&lib, &input);
    let refused = |answer: serde_json::Value, code: &str| {
        assert_eq!(answer["ok"], false, "{answer}");
        assert_eq!(answer["error"], code, "{answer}");
    };
    // Too many terms, a term too long, none, only blanks, no page: refused.
    let many: Vec<String> = (0..17).map(|i| format!("w{i}")).collect();
    let request = serde_json::json!({ "op": "find", "page": 1, "terms": many });
    refused(served.ask(&request.to_string()), "bad-request");
    let request = serde_json::json!({ "op": "find", "page": 1, "terms": ["x".repeat(101)] });
    refused(served.ask(&request.to_string()), "bad-request");
    refused(served.ask(r#"{"op":"find","page":1}"#), "bad-request");
    refused(
        served.ask(r#"{"op":"find","page":1,"terms":["  "]}"#),
        "bad-request",
    );
    refused(served.ask(r#"{"op":"find","terms":["a"]}"#), "bad-request");
    refused(
        served.ask(r#"{"op":"find","page":2,"terms":["a"]}"#),
        "out-of-range",
    );
    // At the limits it answers; a word that isn't there finds nothing.
    let at_cap: Vec<String> = (0..16).map(|i| format!("w{i}")).collect();
    let request = serde_json::json!({ "op": "find", "page": 1, "terms": at_cap });
    assert_eq!(served.ask(&request.to_string())["ok"], true);
    let request = serde_json::json!({ "op": "find", "page": 1, "terms": ["y".repeat(100)] });
    let answer = served.ask(&request.to_string());
    assert_eq!(answer["matches"], serde_json::json!([]), "{answer}");
    // Every "a" on the page is fewer than the match cap: the answer is complete.
    let answer = served.ask(r#"{"op":"find","page":1,"terms":["a"]}"#);
    assert_eq!(answer["truncated"], false, "{answer}");
    // Still serving after all that.
    assert_eq!(served.ask(r#"{"op":"count"}"#)["pages"], 2);
    assert_eq!(served.quit(), Some(0));
}

#[test]
fn found_words_are_placed_on_the_page_as_drawn() {
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("turned.pdf");
    fs::write(&input, search_pdf(true)).unwrap();
    let (mut served, hello) = Served::start(&lib, &input);
    // The turned page is drawn landscape.
    assert_eq!(hello["sizes"][1], serde_json::json!([842.0, 595.0]));
    let found = served.ask(r#"{"op":"find","page":1,"terms":["grapple"]}"#);
    let matches = found["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 2, "{found}");
    let r = first_rect(&matches[0]);
    // Turned clockwise, the top of the page is on the right: the word is a tall,
    // narrow box near the right edge.
    assert!(r[3] - r[1] > r[2] - r[0], "{r:?}");
    assert!(r[0] > 0.8, "{r:?}");
    assert_eq!(served.quit(), Some(0));
}

#[test]
fn the_reader_finds_words_through_the_serve_mode() {
    use archivist_core::reader::PdfBook;
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("search.pdf");
    fs::write(&path, search_pdf(false)).unwrap();
    let book = PdfBook::open(
        &RenderConfig::new(HELPER, lib),
        &path,
        std::time::Duration::from_secs(60),
    )
    .unwrap();
    // Terms are cleaned and capped before they are sent: repeats, blanks and the ones
    // past the caps are dropped or cut, so the helper never refuses them.
    let mut terms: Vec<String> = vec!["  grapple ".into(), "GRAPPLE".into(), "".into()];
    terms.extend((0..30).map(|i| format!("filler{i}")));
    terms.push("x".repeat(500));
    let found = book.find(1, &terms).unwrap();
    assert_eq!(found.matches.len(), 2, "{found:?}");
    assert!(found.matches.iter().all(|m| m.term == 0));
    assert!(!found.truncated);
    assert!(book.find(1, &[]).unwrap().matches.is_empty());
    assert!(book.find(5, &["a".into()]).is_err());
    // Pages are still drawn by the same helper.
    assert!(book.page(1, 400).is_ok());
}

/// A PDF with one line of Helvetica text per page.
fn pdf_with_pages(pages: &[&str]) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let kids: Vec<Object> = pages
        .iter()
        .map(|text| {
            let content = doc.add_object(Stream::new(
                dictionary! {},
                format!("BT /F1 12 Tf 50 700 Td ({text}) Tj ET").into_bytes(),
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
            "Type" => "Pages", "Kids" => kids, "Count" => pages.len() as i64,
        }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

/// A PDF whose pages have these lines of Helvetica text, top to bottom.
fn pdf_with_lines(pages: &[Vec<String>]) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let kids: Vec<Object> = pages
        .iter()
        .map(|lines| {
            let mut ops = String::from("BT /F1 11 Tf 50 800 Td 14 TL ");
            for line in lines {
                ops += &format!("({line}) Tj T* ");
            }
            ops += "ET";
            let content = doc.add_object(Stream::new(dictionary! {}, ops.into_bytes()));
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
            "Type" => "Pages", "Kids" => kids, "Count" => pages.len() as i64,
        }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

/// The clean-up rules on text as PDFium really gives it (`docs/indexing.md` §3.1): a
/// running head and page numbers on every page, a storefront watermark at the foot of
/// every page, a word split at a line end.
#[test]
fn clean_up_rules_on_real_pdf_text() {
    use archivist_core::{
        index::{self, Locator, SearchOptions, TextIndex, Worker},
        Library, NoProgress, ReadOnlyLibrary,
    };
    use std::sync::atomic::AtomicBool;
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let prose = [
        "Travel across the northern wastes takes many days.",
        "Merchants in the river towns trade salt for furs.",
        "Each camp needs a watch through the long night.",
        "Storms come down from the mountains without warning.",
        "The old roads are marked by cairns of grey stone.",
        "Wolves follow the herds when the snow is deep.",
    ];
    let pages: Vec<Vec<String>> = (0..6)
        .map(|n| {
            let mut lines = vec!["Atlas of the Frozen Reach".to_owned()];
            lines.push(prose[n].to_owned());
            if n == 3 {
                lines.push("Instead of an attack you can try to grap-".to_owned());
                lines.push("ple a creature of your size.".to_owned());
            }
            lines.push(prose[(n + 2) % 6].to_owned());
            lines.push("Licensed to Jane Doe, Order 4417215".to_owned());
            lines.push((n + 1).to_string());
            lines
        })
        .collect();
    fs::write(dir.path().join("Atlas.pdf"), pdf_with_lines(&pages)).unwrap();
    let mut library = Library::create(dir.path(), "T", "ttrpg").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let reader = ReadOnlyLibrary::open(dir.path()).unwrap();
    let config = RenderConfig::new(HELPER, &lib);
    {
        let mut writer = TextIndex::open_writer(&reader).unwrap();
        let report = Worker::new(&reader, &mut writer, Some(&config))
            .run(&NoProgress, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(report.indexed, 1, "{report:?}");
    }
    let index = index::open_for_search(&reader).unwrap();
    let find = |q: &str| {
        index::search(&reader, &index, q, &SearchOptions::default())
            .unwrap()
            .books
            .into_iter()
            .flat_map(|b| b.pages)
            .map(|p| (p.citation.at.page.unwrap(), p.snippet))
            .collect::<Vec<_>>()
    };
    let grapple = find("grapple");
    assert_eq!(grapple.len(), 1, "{grapple:?}");
    assert_eq!(grapple[0].0, 3);
    assert!(find("jane").is_empty() && find("4417215").is_empty());
    assert!(find("atlas").is_empty(), "the running head is not searched");
    let hash = library
        .catalog()
        .location_get("Atlas.pdf")
        .unwrap()
        .unwrap()
        .hash
        .unwrap();
    let page = index::page(&reader, &index, &hash, Locator::page(2))
        .unwrap()
        .unwrap();
    assert!(
        page.text.contains("Atlas of the Frozen Reach"),
        "{}",
        page.text
    );
    assert!(!page.text.contains("Jane"), "{}", page.text);
}

/// Search inside books end to end with real PDFs and PDFium (`docs/indexing.md` §9,
/// phase 1a): a phrase only in the supplement cites the supplement's hash and page;
/// replacing the supplement replaces its text.
#[test]
fn search_inside_books_with_real_pdfs() {
    use archivist_core::{
        index::{self, SearchOptions, TextIndex, Worker},
        Library, NoProgress, ReadOnlyLibrary,
    };
    use std::sync::atomic::AtomicBool;
    let Some(lib) = pdfium() else {
        eprintln!("ARCHIVIST_PDFIUM not set: skipped");
        return;
    };
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("Rulebook")).unwrap();
    let rulebook = pdf_with_pages(&["Contents", "You can grapple a creature.", "Ice dragon lair"]);
    let supplement = pdf_with_pages(&["Maps", "Region", "The frost giant citadel stands here."]);
    const SUPPLEMENT: &str = "Rulebook/Rulebook - Supplement.pdf";
    fs::write(dir.path().join("Rulebook/Rulebook.pdf"), &rulebook).unwrap();
    fs::write(dir.path().join(SUPPLEMENT), &supplement).unwrap();
    let mut library = Library::create(dir.path(), "T", "ttrpg").unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let hash_of = |library: &Library| {
        library
            .catalog()
            .location_get(SUPPLEMENT)
            .unwrap()
            .unwrap()
            .hash
            .unwrap()
    };
    let config = RenderConfig::new(HELPER, &lib);
    let pass = || {
        let reader = ReadOnlyLibrary::open(dir.path()).unwrap();
        let mut writer = TextIndex::open_writer(&reader).unwrap();
        let report = Worker::new(&reader, &mut writer, Some(&config))
            .run(&NoProgress, &AtomicBool::new(false))
            .unwrap();
        report
    };
    let find = |q: &str| {
        let reader = ReadOnlyLibrary::open(dir.path()).unwrap();
        let index = index::open_for_search(&reader).unwrap();
        index::search(&reader, &index, q, &SearchOptions::default())
            .unwrap()
            .books
            .into_iter()
            .flat_map(|b| b.pages)
            .map(|p| (p.citation.hash, p.citation.at.page.unwrap()))
            .collect::<Vec<_>>()
    };
    let report = pass();
    assert_eq!((report.indexed, report.pages), (2, 6), "{report:?}");
    assert_eq!(
        find("\"frost giant citadel\""),
        vec![(hash_of(&library), 2)]
    );
    assert_eq!(find("grappling").len(), 1);

    fs::write(
        dir.path().join(SUPPLEMENT),
        pdf_with_pages(&["Maps", "The obsidian gate opens."]),
    )
    .unwrap();
    library.scan(&NoProgress, &AtomicBool::new(false)).unwrap();
    let report = pass();
    assert_eq!(report.indexed, 1, "{report:?}");
    assert!(find("citadel").is_empty());
    assert_eq!(find("obsidian gate"), vec![(hash_of(&library), 1)]);
}
