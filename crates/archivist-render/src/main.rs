//! `archivist-render`: draws page 1 of a PDF with PDFium and writes it as a PNG.
//!
//! PDFs are untrusted and PDFium is C++, so Archivist never loads PDFium into its own
//! process: it runs this helper once per file (design §3, "Rendering") and treats any
//! exit it does not recognise as a crash. The helper is deliberately small and knows
//! nothing about libraries or the cache.
//!
//! ```text
//! archivist-render --pdfium <library> --input <pdf> --output <png>
//!                  [--size <px>] [--max-bytes <n>] [--timeout <secs>]
//! archivist-render --pdfium <library> --probe
//! archivist-render --version
//! ```
//!
//! The page is scaled so its long edge is `--size` pixels (default 512, at most
//! [`MAX_SIZE`]), keeping its aspect ratio, on white. Exit codes are in [`exit`]; a
//! one-line reason goes to stderr. Limits inside the helper too: files over
//! `--max-bytes` are not opened, and a watchdog ends the process after `--timeout`
//! seconds even when nobody is waiting for it any more.

use pdfium_render::prelude::*;
use std::{path::PathBuf, process::ExitCode, time::Duration};

/// Exit codes (the protocol; `archivist_core::thumbs::render` maps them).
mod exit {
    pub const OK: u8 = 0;
    /// Bad arguments.
    pub const USAGE: u8 = 2;
    /// The document has no pages.
    pub const NO_PAGE: u8 = 3;
    /// The document needs a password.
    pub const ENCRYPTED: u8 = 4;
    /// PDFium could not open or draw it (damaged, unsupported) or the output could
    /// not be written.
    pub const ERROR: u8 = 5;
    /// Larger than `--max-bytes`: not opened.
    pub const TOO_LARGE: u8 = 6;
    /// The watchdog fired.
    pub const TIMEOUT: u8 = 7;
    /// The PDFium library could not be loaded.
    pub const NO_LIBRARY: u8 = 8;
}

/// Version of the argv / exit code protocol, printed by `--version`.
const PROTOCOL: u32 = 1;
/// Largest long edge drawn, whatever is asked: 2048² RGBA is 16 MB.
const MAX_SIZE: u32 = 2048;
const MIN_SIZE: u32 = 16;
/// Default `--max-bytes` (Archivist's PDF extraction cap).
const DEFAULT_MAX_BYTES: u64 = 200 * 1024 * 1024;
const DEFAULT_TIMEOUT_SECS: u64 = 15;

struct Request {
    pdfium: PathBuf,
    input: Option<PathBuf>,
    output: Option<PathBuf>,
    size: u32,
    max_bytes: u64,
    timeout: Duration,
    probe: bool,
}

fn parse(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<Request, String> {
    let mut pdfium = None;
    let mut req = Request {
        pdfium: PathBuf::new(),
        input: None,
        output: None,
        size: 512,
        max_bytes: DEFAULT_MAX_BYTES,
        timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        probe: false,
    };
    while let Some(arg) = args.next() {
        let arg = arg
            .into_string()
            .map_err(|a| format!("unexpected argument {a:?}"))?;
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        let number = |v: std::ffi::OsString| {
            v.to_str()
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or_else(|| format!("{arg}: not a number: {v:?}"))
        };
        match arg.as_str() {
            "--pdfium" => pdfium = Some(PathBuf::from(value()?)),
            "--input" => req.input = Some(PathBuf::from(value()?)),
            "--output" => req.output = Some(PathBuf::from(value()?)),
            "--size" => {
                let n = number(value()?)?;
                req.size = u32::try_from(n)
                    .unwrap_or(MAX_SIZE)
                    .clamp(MIN_SIZE, MAX_SIZE);
            }
            "--max-bytes" => req.max_bytes = number(value()?)?,
            "--timeout" => req.timeout = Duration::from_secs(number(value()?)?.max(1)),
            "--probe" => req.probe = true,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    req.pdfium = pdfium.ok_or("--pdfium is required")?;
    if !req.probe && (req.input.is_none() || req.output.is_none()) {
        return Err("--input and --output are required".into());
    }
    Ok(req)
}

/// A failure: exit code and the line for stderr.
struct Fail(u8, String);

fn fail(code: u8) -> impl Fn(PdfiumError) -> Fail {
    move |e| Fail(code, format!("{e:?}"))
}

/// Pixel size of a page of `width` × `height` points with its long edge at `size`.
fn target(width: f32, height: f32, size: u32) -> Option<(u32, u32)> {
    if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
        return None;
    }
    let long = width.max(height);
    let scale = size as f32 / long;
    let px = |v: f32| ((v * scale).round() as u32).clamp(1, size);
    Some((px(width), px(height)))
}

fn run(req: &Request) -> Result<(), Fail> {
    let bindings = Pdfium::bind_to_library(&req.pdfium).map_err(fail(exit::NO_LIBRARY))?;
    let pdfium = Pdfium::new(bindings);
    if req.probe {
        println!("PDFium loaded from {}", req.pdfium.display());
        return Ok(());
    }
    let (Some(input), Some(output)) = (&req.input, &req.output) else {
        return Err(Fail(
            exit::USAGE,
            "--input and --output are required".into(),
        ));
    };
    let size = std::fs::metadata(input)
        .map_err(|e| Fail(exit::ERROR, format!("cannot read {}: {e}", input.display())))?
        .len();
    if size > req.max_bytes {
        return Err(Fail(
            exit::TOO_LARGE,
            format!("{size} bytes, more than {}", req.max_bytes),
        ));
    }
    let file = std::fs::File::open(input)
        .map_err(|e| Fail(exit::ERROR, format!("cannot open {}: {e}", input.display())))?;
    let document = pdfium
        .load_pdf_from_reader(file, None)
        .map_err(|e| match e {
            PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError) => {
                Fail(exit::ENCRYPTED, "password required".into())
            }
            e => Fail(exit::ERROR, format!("cannot open the PDF: {e:?}")),
        })?;
    let pages = document.pages();
    if pages.is_empty() {
        return Err(Fail(exit::NO_PAGE, "no pages".into()));
    }
    let page = pages.get(0).map_err(fail(exit::ERROR))?;
    let (width, height) = target(page.width().value, page.height().value, req.size)
        .ok_or_else(|| Fail(exit::ERROR, "page has no size".into()))?;
    let config = PdfRenderConfig::new()
        .set_target_size(width as Pixels, height as Pixels)
        .set_clear_color(PdfColor::WHITE)
        .render_form_data(true);
    let bitmap = page
        .render_with_config(&config)
        .map_err(fail(exit::ERROR))?;
    let (w, h) = (bitmap.width(), bitmap.height());
    let (w, h) = (u32::try_from(w).unwrap_or(0), u32::try_from(h).unwrap_or(0));
    if w == 0 || h == 0 || w > MAX_SIZE || h > MAX_SIZE {
        return Err(Fail(exit::ERROR, format!("unexpected bitmap size {w}x{h}")));
    }
    let rgba = bitmap.as_rgba_bytes();
    let image = image::RgbaImage::from_raw(w, h, rgba)
        .ok_or_else(|| Fail(exit::ERROR, "bitmap buffer has the wrong length".into()))?;
    // The page is drawn on white: the alpha channel carries nothing.
    let rgb = image::DynamicImage::ImageRgba8(image).into_rgb8();
    rgb.save_with_format(output, image::ImageFormat::Png)
        .map_err(|e| {
            Fail(
                exit::ERROR,
                format!("cannot write {}: {e}", output.display()),
            )
        })?;
    Ok(())
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|a| a == "--version") {
        println!(
            "archivist-render {} protocol {PROTOCOL} pdfium chromium/8125",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }
    let req = match parse(args) {
        Ok(req) => req,
        Err(message) => {
            eprintln!("archivist-render: {message}");
            return ExitCode::from(exit::USAGE);
        }
    };
    // Whatever PDFium does, this process ends in time (also when the caller is gone).
    let timeout = req.timeout;
    std::thread::spawn(move || {
        std::thread::sleep(timeout);
        eprintln!("archivist-render: stopped after {} s", timeout.as_secs());
        std::process::exit(i32::from(exit::TIMEOUT));
    });
    match run(&req) {
        Ok(()) => ExitCode::from(exit::OK),
        Err(Fail(code, message)) => {
            eprintln!("archivist-render: {message}");
            ExitCode::from(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> impl Iterator<Item = std::ffi::OsString> {
        list.iter()
            .map(std::ffi::OsString::from)
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn arguments_are_parsed_and_clamped() {
        let req = parse(args(&[
            "--pdfium",
            "p.dll",
            "--input",
            "a.pdf",
            "--output",
            "o.png",
            "--size",
            "99999",
            "--max-bytes",
            "10",
            "--timeout",
            "0",
        ]))
        .unwrap();
        assert_eq!(req.size, MAX_SIZE);
        assert_eq!(req.max_bytes, 10);
        assert_eq!(req.timeout, Duration::from_secs(1));
        assert!(parse(args(&["--input", "a.pdf", "--output", "o.png"])).is_err());
        assert!(parse(args(&["--pdfium", "p", "--input", "a.pdf"])).is_err());
        assert!(parse(args(&["--pdfium", "p", "--probe"])).unwrap().probe);
        assert!(parse(args(&["--pdfium", "p", "--bogus"])).is_err());
        assert!(parse(args(&["--pdfium", "p", "--size", "x"])).is_err());
    }

    #[test]
    fn target_size_keeps_the_aspect_ratio() {
        assert_eq!(target(595.0, 842.0, 512), Some((362, 512)));
        assert_eq!(target(842.0, 595.0, 512), Some((512, 362)));
        assert_eq!(target(1.0, 100_000.0, 512), Some((1, 512)));
        assert_eq!(target(0.0, 10.0, 512), None);
        assert_eq!(target(f32::NAN, 10.0, 512), None);
    }
}
