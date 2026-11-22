//! `--serve`: keep one document open and draw pages on request (the in-app reader).
//!
//! The protocol is line-delimited JSON on stdin and stdout:
//!
//! 1. Once the document is open the helper writes a hello line,
//!    `{"ok":true,"protocol":6,"pages":N,"sizes":[[w,h],…]}` (page sizes in points, for
//!    the first [`MAX_SIZES`] pages). A document that cannot be opened ends the process
//!    with the one-shot exit codes instead (3 no pages, 4 password, 5 unreadable, 6 too
//!    large, 8 no PDFium).
//! 2. Requests, one per line:
//!    - `{"op":"render","page":i,"width":w}`: page `i` (from 0) drawn `w` pixels wide
//!      (clamped to [`MIN_WIDTH`]..[`MAX_WIDTH`], at most [`MAX_PIXELS`] in all) on
//!      white, as a JPEG. Answer: `{"ok":true,"page":i,"width":W,"height":H,"len":L}`
//!      and then exactly `L` bytes of JPEG.
//!    - `{"op":"find","page":i,"terms":[t,…]}` (protocol 5): where the terms occur on
//!      page `i`, by PDFium's own text search (`FPDFText_FindStart` / `FindNext`),
//!      case-insensitive, whole words when a term is made of words (falling back to
//!      anywhere for a term of four or more characters that finds nothing that way).
//!      At most [`MAX_FIND_TERMS`] terms of at most [`MAX_FIND_TERM_CHARS`] characters
//!      (more is a `bad-request`). Answer:
//!      `{"ok":true,"page":i,"matches":[{"term":k,"rects":[[l,t,r,b],…]},…],
//!      "truncated":false}`: matches in reading order, each with up to
//!      [`MAX_MATCH_RECTS`] rectangles as fractions (0..1) of the page as `render` draws
//!      it, from its top-left corner (so rotation and the crop box are already
//!      applied). At most [`MAX_FIND_MATCHES`] matches and [`FIND_BUDGET`] of searching
//!      per page; reaching either answers what was found with `"truncated":true`.
//!    - `{"op":"outline"}` (protocol 6): the bookmarks, for the reader's contents panel:
//!      `{"ok":true,"outline":[{"title":"…","depth":d,"page":p},…],"truncated":false}`,
//!      as `--text` gives them (`text::outline`), at most [`MAX_OUTLINE_ENTRIES`] entries
//!      and [`MAX_OUTLINE_CHARS`] title characters so the line stays well under the
//!      caller's 1 MB line limit.
//!    - `{"op":"count"}`: `{"ok":true,"pages":N}`.
//!    - `{"op":"quit"}`, or the end of stdin: the helper exits with 0.
//! 3. A request that fails gets `{"ok":false,"error":<code>,"message":…}` with `code`
//!    `out-of-range`, `render`, `find` or `bad-request`, and the helper carries on.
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

/// `find`: terms in one request at most.
pub const MAX_FIND_TERMS: usize = 16;
/// `find`: characters of one term at most.
pub const MAX_FIND_TERM_CHARS: usize = 100;
/// `find`: matches answered at most (the answer then says `truncated`).
pub const MAX_FIND_MATCHES: usize = 256;
/// `find`: rectangles per match at most (a phrase over a few lines has a few).
pub const MAX_MATCH_RECTS: usize = 16;
/// `find`: time spent searching one page before answering with what was found
/// (`truncated`). The watchdog's `--timeout` still bounds a single PDFium call.
pub const FIND_BUDGET: Duration = Duration::from_secs(3);
/// `outline`: entries answered at most.
pub const MAX_OUTLINE_ENTRIES: usize = 5_000;
/// `outline`: title characters answered at most (with the JSON around them the line
/// stays under 1 MB even for titles of multi-byte characters).
pub const MAX_OUTLINE_CHARS: usize = 150_000;

#[derive(Deserialize)]
struct Op {
    op: String,
    page: Option<i64>,
    width: Option<u64>,
    terms: Option<Vec<String>>,
}

/// One place a term was found: `[left, top, right, bottom]` rectangles as fractions of
/// the page as [`render`] draws it (rotation and crop box included), from its top-left.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Found {
    pub term: usize,
    pub rects: Vec<[f32; 4]>,
}

/// Why a `find` request is refused before anything is searched.
pub fn check_terms(terms: Option<&[String]>) -> Result<Vec<String>, String> {
    let terms = terms.ok_or("find needs page and terms")?;
    if terms.len() > MAX_FIND_TERMS {
        return Err(format!("at most {MAX_FIND_TERMS} terms"));
    }
    if terms
        .iter()
        .any(|t| t.chars().count() > MAX_FIND_TERM_CHARS)
    {
        return Err(format!(
            "a term has more than {MAX_FIND_TERM_CHARS} characters"
        ));
    }
    let terms: Vec<String> = terms.iter().map(|t| t.trim().to_owned()).collect();
    if terms.iter().all(String::is_empty) {
        return Err("find needs a term".into());
    }
    Ok(terms)
}

/// Whether `term` is searched as whole words: words of letters and digits (with
/// inner hyphens and apostrophes), not a fragment of punctuation or a symbol.
fn whole_words(term: &str) -> bool {
    term.chars().count() >= 2
        && term
            .chars()
            .all(|c| c.is_alphanumeric() || c == ' ' || c == '-' || c == '\'' || c == '’')
}

/// Where `terms` (an index each, blank ones skipped) occur on page `index`, in reading
/// order, case-insensitive: whole words when the term is made of words, else (or when
/// that finds nothing for a term of four or more characters) anywhere. Stops at
/// [`MAX_FIND_MATCHES`] or after `budget`, answering `truncated`.
pub fn find(
    document: &PdfDocument,
    index: i64,
    terms: &[String],
    budget: Duration,
) -> Result<(Vec<Found>, bool), Fail> {
    let started = Instant::now();
    let pages = document.pages();
    let i = i32::try_from(index)
        .ok()
        .filter(|i| (0..pages.len()).contains(i))
        .ok_or_else(|| Fail(exit::USAGE, format!("no page {index}")))?;
    let page = pages
        .get(i)
        .map_err(|e| Fail(exit::ERROR, format!("{e:?}")))?;
    let text = page
        .text()
        .map_err(|e| Fail(exit::ERROR, format!("no text: {e:?}")))?;
    // The page as `render` would draw it at the largest size: corners in pixels of
    // that bitmap, divided by its size, are fractions of what is on screen.
    let (w, h) = fit(
        page.width().value,
        page.height().value,
        u64::from(MAX_WIDTH),
    )
    .ok_or_else(|| Fail(exit::ERROR, "page has no size".into()))?;
    let config = PdfRenderConfig::new().set_target_size(w as Pixels, h as Pixels);
    let corner = |x: PdfPoints, y: PdfPoints| {
        page.points_to_pixels(x, y, &config)
            .ok()
            .map(|(px, py)| (px as f32 / w as f32, py as f32 / h as f32))
    };
    let mut found: Vec<Found> = Vec::new();
    let mut truncated = false;
    'terms: for (t, term) in terms.iter().enumerate() {
        if term.is_empty() {
            continue;
        }
        let whole = whole_words(term);
        let tries: &[bool] = if whole && term.chars().count() >= 4 {
            &[true, false]
        } else if whole {
            &[true]
        } else {
            &[false]
        };
        for &whole in tries {
            let options = PdfSearchOptions::new()
                .match_case(false)
                .match_whole_word(whole);
            let Ok(search) = text.search(term, &options) else {
                continue 'terms;
            };
            let before = found.len();
            while let Some(segments) = search.find_next() {
                if found.len() >= MAX_FIND_MATCHES || started.elapsed() > budget {
                    truncated = true;
                    break 'terms;
                }
                let rects: Vec<[f32; 4]> = segments
                    .iter()
                    .filter_map(|s| {
                        let b = s.bounds();
                        let (x0, y0) = corner(b.left(), b.top())?;
                        let (x1, y1) = corner(b.right(), b.bottom())?;
                        let c = |v: f32| v.clamp(0.0, 1.0);
                        Some([c(x0.min(x1)), c(y0.min(y1)), c(x0.max(x1)), c(y0.max(y1))])
                    })
                    .filter(|r| r[2] > r[0] && r[3] > r[1])
                    .take(MAX_MATCH_RECTS)
                    .collect();
                // The same words found for two terms ("grapple" and "grapple rules")
                // are kept once, for the first.
                if !rects.is_empty() && !found.iter().any(|f| f.rects == rects) {
                    found.push(Found { term: t, rects });
                }
            }
            if found.len() > before {
                break;
            }
        }
    }
    // Reading order: by line (top, in bands of a fraction of a line), then left.
    found.sort_by(|a, b| {
        let key = |f: &Found| ((f.rects[0][1] * 200.0).floor() as i32, f.rects[0][0]);
        let (ka, kb) = (key(a), key(b));
        ka.0.cmp(&kb.0).then(ka.1.total_cmp(&kb.1))
    });
    Ok((found, truncated))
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
            "outline" => {
                watch.set(true);
                let (entries, truncated) = crate::text::outline_within(
                    document,
                    count,
                    MAX_OUTLINE_ENTRIES,
                    MAX_OUTLINE_CHARS,
                );
                watch.set(false);
                line(
                    &mut out,
                    &serde_json::json!({
                        "ok": true, "outline": entries, "truncated": truncated,
                    }),
                )
                .map_err(io)?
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
            "find" => {
                let Some(page) = op.page else {
                    line(
                        &mut out,
                        &refuse("bad-request", "find needs page and terms"),
                    )
                    .map_err(io)?;
                    continue;
                };
                let terms = match check_terms(op.terms.as_deref()) {
                    Ok(terms) => terms,
                    Err(message) => {
                        line(&mut out, &refuse("bad-request", message)).map_err(io)?;
                        continue;
                    }
                };
                if !(0..i64::from(count)).contains(&page) {
                    let message = format!("no page {page} (the document has {count})");
                    line(&mut out, &refuse("out-of-range", message)).map_err(io)?;
                    continue;
                }
                watch.set(true);
                let searched = find(document, page, &terms, FIND_BUDGET);
                watch.set(false);
                match searched {
                    Ok((matches, truncated)) => line(
                        &mut out,
                        &serde_json::json!({
                            "ok": true, "page": page, "matches": matches,
                            "truncated": truncated,
                        }),
                    )
                    .map_err(io)?,
                    Err(Fail(_, message)) => {
                        line(&mut out, &refuse("find", message)).map_err(io)?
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
