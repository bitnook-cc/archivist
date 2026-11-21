//! A fake `archivist-render` for the integration tests (`tests/render.rs`): same
//! arguments, no PDFium. It appends a line to `<input>.calls`, then acts by the input's
//! file name:
//! - contains `crash`: aborts (like a PDFium crash);
//! - contains `hang`: sleeps for a minute (ignores `--timeout`, like a stuck renderer);
//! - contains `encrypted`: exits 4 (needs a password);
//! - contains `nolib`: exits 8 (PDFium not loadable);
//! - contains `garbage`: exits 0 after writing a file that is not a PNG;
//! - otherwise: writes a 362×512 PNG filled with [`COLOR`] and exits 0.

use std::{io::Write, path::PathBuf};

const COLOR: [u8; 3] = [40, 160, 90];

fn main() {
    let mut args = std::env::args_os().skip(1);
    let (mut input, mut output) = (None, None);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--input") => input = args.next().map(PathBuf::from),
            Some("--output") => output = args.next().map(PathBuf::from),
            Some("--pdfium" | "--size" | "--max-bytes" | "--timeout") => {
                args.next();
            }
            _ => std::process::exit(2),
        }
    }
    let (Some(input), Some(output)) = (input, output) else {
        std::process::exit(2)
    };
    let mut calls = input.as_os_str().to_owned();
    calls.push(".calls");
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(PathBuf::from(calls))
    {
        let _ = writeln!(log, "{}", std::process::id());
    }
    let name = input
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if name.contains("crash") {
        std::process::abort();
    }
    if name.contains("hang") {
        std::thread::sleep(std::time::Duration::from_secs(60));
        return;
    }
    if name.contains("encrypted") {
        std::process::exit(4);
    }
    if name.contains("nolib") {
        std::process::exit(8);
    }
    if name.contains("garbage") {
        std::fs::write(&output, b"not a png").unwrap();
        return;
    }
    image::RgbImage::from_pixel(362, 512, image::Rgb(COLOR))
        .save_with_format(&output, image::ImageFormat::Png)
        .unwrap();
}
