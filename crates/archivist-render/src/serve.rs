//! `--serve`: keep one document open and draw pages on request (the in-app reader).
//!
//! The protocol is line-delimited JSON on stdin and stdout:
//!
//! 1. Once the document is open the helper writes a hello line,
//!    `{"ok":true,"protocol":2,"pages":N,"sizes":[[w,h],…]}` (page sizes in points, for
//!    the first [`MAX_SIZES`] pages). A document that cannot be opened ends the process
//!    with the one-shot exit codes instead (3 no pages, 4 password, 5 unreadable, 6 too
//!    large, 8 no PDFium).
//! 2. Requests, one per line:
//!    - `{"op":"render","page":i,"width":w}`: page `i` (from 0) drawn `w` pixels wide
//!      (clamped to [`MIN_WIDTH`]..[`MAX_WIDTH`], at most [`MAX_PIXELS`] in all) on
//!      white, as a JPEG. Answer: `{"ok":true,"page":i,"width":W,"height":H,"len":L}`
//!      and then exactly `L` bytes of JPEG.
//!    - `{"op":"count"}`: `{"ok":true,"pages":N}`.
//!    - `{"op":"quit"}`, or the end of stdin: the helper exits with 0.
//! 3. A request that fails gets `{"ok":false,"error":<code>,"message":…}` with `code`
//!    `out-of-range`, `render` or `bad-request`, and the helper carries on.
//!
//! The watchdog ends the process with exit code 7 when opening the document or one
//! request takes longer than
//! `--timeout`, and with 0 after `--idle` seconds without a request (the caller starts
//! a new helper when it needs one again). A crash simply ends the process: the caller
//! sees the pipe close.

use crate::{draw, exit, Fail};
use pdfium_render::prelude::*;
use serde::Deserialize;
use std::{
    io::{BufRead, Read, Write},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Default `--idle`: leave after five minutes without a request.
pub const DEFAULT_IDLE_SECS: u64 = 300;
/// Page sizes sent in the hello line.
const MAX_SIZES: i32 = 10_000;
pub const MIN_WIDTH: u32 = 16;
pub const MAX_WIDTH: u32 = 4096;
/// Largest page drawn: 4096 × 4096 pixels (64 MB of RGBA).
pub const MAX_PIXELS: u64 = 4096 * 4096;
/// Longest request line read.
const MAX_LINE: u64 = 64 * 1024;
const JPEG_QUALITY: u8 = 88;

#[derive(Deserialize)]
struct Op {
    op: String,
    page: Option<i64>,
    width: Option<u64>,
}

/// Pixel size of a page of `width` × `height` points drawn `want` pixels wide, within
/// the limits.
pub fn fit(width: f32, height: f32, want: u64) -> Option<(u32, u32)> {
    if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
        return None;
    }
    let want = want.clamp(u64::from(MIN_WIDTH), u64::from(MAX_WIDTH)) as f64;
    let aspect = f64::from(height) / f64::from(width);
    let mut w = want;
    let mut h = want * aspect;
    // Very tall pages: keep within the pixel budget and the side limit.
    let scale = ((MAX_PIXELS as f64) / (w * h))
        .sqrt()
        .min(f64::from(MAX_WIDTH) / h)
        .min(1.0);
    w *= scale;
    h *= scale;
    let px = |v: f64| (v.round() as u32).clamp(1, MAX_WIDTH);
    Some((px(w), px(h)))
}

/// Busy or idle since when; read by the watchdog.
pub struct Watch {
    state: Mutex<(bool, Instant)>,
}

impl Watch {
    fn set(&self, busy: bool) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = (busy, Instant::now());
    }
}

/// Start the watchdog, busy: opening the document counts like a request until
/// [`run`] has sent the hello line.
pub fn start_watchdog(timeout: Duration, idle: Duration) -> Arc<Watch> {
    let watch = Arc::new(Watch {
        state: Mutex::new((true, Instant::now())),
    });
    let seen = watch.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(50));
        let (busy, since) = *seen.state.lock().unwrap_or_else(|e| e.into_inner());
        if busy && since.elapsed() > timeout {
            eprintln!(
                "archivist-render: opening or a page took longer than {} s",
                timeout.as_secs()
            );
            std::process::exit(i32::from(exit::TIMEOUT));
        }
        if !busy && since.elapsed() > idle {
            std::process::exit(i32::from(exit::OK));
        }
    });
    watch
}

fn line(out: &mut impl Write, value: &serde_json::Value) -> std::io::Result<()> {
    serde_json::to_writer(&mut *out, value)?;
    out.write_all(b"\n")?;
    out.flush()
}

fn refuse(code: &str, message: impl Into<String>) -> serde_json::Value {
    serde_json::json!({ "ok": false, "error": code, "message": message.into() })
}

/// Draw page `index` `want` pixels wide as a JPEG.
fn render(document: &PdfDocument, index: i64, want: u64) -> Result<(u32, u32, Vec<u8>), Fail> {
    let pages = document.pages();
    let i = i32::try_from(index)
        .ok()
        .filter(|i| (0..pages.len()).contains(i))
        .ok_or_else(|| Fail(exit::USAGE, format!("no page {index}")))?;
    let page = pages
        .get(i)
        .map_err(|e| Fail(exit::ERROR, format!("{e:?}")))?;
    let (w, h) = fit(page.width().value, page.height().value, want)
        .ok_or_else(|| Fail(exit::ERROR, "page has no size".into()))?;
    let rgb = draw(&page, w, h, MAX_WIDTH)?;
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode_image(&rgb)
        .map_err(|e| Fail(exit::ERROR, format!("cannot encode the page: {e}")))?;
    Ok((rgb.width(), rgb.height(), jpeg))
}

pub fn run(document: &PdfDocument, watch: &Watch) -> Result<(), Fail> {
    let pages = document.pages();
    let count = pages.len();
    if count <= 0 {
        return Err(Fail(exit::NO_PAGE, "no pages".into()));
    }
    let sizes: Vec<[f32; 2]> = (0..count.min(MAX_SIZES))
        .map(|i| {
            pages
                .page_size(i)
                .map(|r| [r.width().value, r.height().value])
                .unwrap_or([0.0, 0.0])
        })
        .collect();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let io = |e: std::io::Error| Fail(exit::OK, format!("the caller went away: {e}"));
    line(
        &mut out,
        &serde_json::json!({
            "ok": true, "protocol": crate::PROTOCOL, "pages": count, "sizes": sizes,
        }),
    )
    .map_err(io)?;
    watch.set(false);
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    loop {
        let mut buf = Vec::new();
        let n = (&mut input)
            .take(MAX_LINE)
            .read_until(b'\n', &mut buf)
            .map_err(io)?;
        if n == 0 {
            return Ok(()); // the caller closed stdin
        }
        if !buf.ends_with(b"\n") && n as u64 == MAX_LINE {
            return Err(Fail(exit::USAGE, "request line too long".into()));
        }
        let Ok(op) = serde_json::from_slice::<Op>(&buf) else {
            line(&mut out, &refuse("bad-request", "not a request")).map_err(io)?;
            continue;
        };
        match op.op.as_str() {
            "quit" => return Ok(()),
            "count" => {
                line(&mut out, &serde_json::json!({ "ok": true, "pages": count })).map_err(io)?
            }
            "render" => {
                let (Some(page), Some(width)) = (op.page, op.width) else {
                    line(
                        &mut out,
                        &refuse("bad-request", "render needs page and width"),
                    )
                    .map_err(io)?;
                    continue;
                };
                if !(0..i64::from(count)).contains(&page) {
                    let message = format!("no page {page} (the document has {count})");
                    line(&mut out, &refuse("out-of-range", message)).map_err(io)?;
                    continue;
                }
                watch.set(true);
                let drawn = render(document, page, width);
                watch.set(false);
                match drawn {
                    Ok((w, h, jpeg)) => {
                        line(
                            &mut out,
                            &serde_json::json!({
                                "ok": true, "page": page, "width": w, "height": h,
                                "len": jpeg.len(),
                            }),
                        )
                        .map_err(io)?;
                        out.write_all(&jpeg).map_err(io)?;
                        out.flush().map_err(io)?;
                    }
                    Err(Fail(_, message)) => {
                        line(&mut out, &refuse("render", message)).map_err(io)?
                    }
                }
            }
            other => line(
                &mut out,
                &refuse("bad-request", format!("unknown op {other}")),
            )
            .map_err(io)?,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_keeps_the_aspect_ratio_within_limits() {
        assert_eq!(fit(595.0, 842.0, 1000), Some((1000, 1415)));
        assert_eq!(fit(595.0, 842.0, 1), Some((16, 23)));
        let (w, h) = fit(595.0, 842.0, 100_000).unwrap();
        assert!(w <= MAX_WIDTH && h <= MAX_WIDTH);
        assert!(u64::from(w) * u64::from(h) <= MAX_PIXELS + 2 * u64::from(MAX_WIDTH));
        // A very tall strip stays within the side limit.
        let (w, h) = fit(100.0, 100_000.0, 2000).unwrap();
        assert!(h <= MAX_WIDTH && w >= 1, "{w}x{h}");
        assert_eq!(fit(0.0, 1.0, 100), None);
        assert_eq!(fit(f32::NAN, 1.0, 100), None);
    }
}
