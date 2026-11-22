//! A fake `archivist-render` for the integration tests (`tests/render.rs`,
//! `tests/reader.rs`, `tests/pdf_text.rs`): same arguments, no PDFium. It appends a
//! line to `<input>.calls` (`<pid> max-bytes=<n>`), exits 6 like the real helper when
//! the input is larger than `--max-bytes`, and otherwise acts by the input's file name.
//!
//! One-shot (covers):
//! - contains `crash`: aborts (like a PDFium crash);
//! - contains `hang`: sleeps for a minute (ignores `--timeout`, like a stuck renderer);
//! - contains `encrypted`: exits 4 (needs a password);
//! - contains `nolib`: exits 8 (PDFium not loadable);
//! - contains `garbage`: exits 0 after writing a file that is not a PNG;
//! - otherwise: writes a 362×512 PNG filled with [`COLOR`] and exits 0.
//!
//! `--info` (details, text excerpts): the `/Title (…)`, `/Author (…)`, … of the raw
//! bytes and the page objects counted; `text page <n>` per page when text is asked
//! for; `crash` aborts, `hang` sleeps, `encrypted` exits 4.
//!
//! `--text` (the search index): a header, [`PAGES`] page lines (`text page <n>`,
//! labels `i`, `ii`, `1`, …) and an outline of two chapters (the second with one
//! section), as JSON lines. By file name:
//! - the file has lines `%%page <text>`: one page per such line with that text (`\n`
//!   in it is a line break);
//! - the file has lines `%%outline <depth> <page> <title>`: that outline instead of the
//!   default one;
//! - contains `nolabels`: pages without labels and no outline;
//! - contains `many`: 500 pages;
//! - contains `crash` / `hang`: aborts / sleeps for a minute after the first page;
//! - contains `encrypted`, `unreadable`, `nolib`, `selftimeout`: exits 4, 5, 8, 7;
//! - contains `longline`: page 0's line is 9 MB; `toomuch`: page 0 has 200 001
//!   characters; `garbage`: a line that is not JSON after the header; `outoforder`:
//!   page 1 comes first; `incomplete`: exits 0 without the outline line.
//!
//! `--serve` (the reader): a document of [`PAGES`] pages of 600×800 points. A page is
//! answered with the bytes `page <n> at <width>` (as a "JPEG" of `width` × 4/3 width).
//! - contains `encrypted`: exits 4 before the hello line;
//! - contains `toolarge`: exits 6 before the hello line (over `--max-bytes`);
//! - contains `crash`: aborts when asked for page 1;
//! - contains `hang`: sleeps for a minute when asked for page 1;
//! - contains `garbage`: answers page 1 with a line that is not JSON;
//! - contains `wrongpage`: answers page 1 as page 2;
//! - `--idle <s>`: leaves (exit 0) after that long without a request.

use std::{
    io::{BufRead, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const COLOR: [u8; 3] = [40, 160, 90];
const PAGES: usize = 3;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let (mut input, mut output, mut serve, mut idle) = (None, None, false, 300u64);
    let (mut info, mut text_chars, mut text) = (false, 0usize, false);
    let mut max_bytes: Option<u64> = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--input") => input = args.next().map(PathBuf::from),
            Some("--output") => output = args.next().map(PathBuf::from),
            Some("--serve") => serve = true,
            Some("--info") => info = true,
            Some("--text") => text = true,
            Some("--text-chars") => {
                text_chars = args
                    .next()
                    .and_then(|v| v.to_str().and_then(|s| s.parse().ok()))
                    .unwrap_or(0)
            }
            Some("--idle") => {
                idle = args
                    .next()
                    .and_then(|v| v.to_str().and_then(|s| s.parse().ok()))
                    .unwrap_or(300)
            }
            Some("--max-bytes") => {
                max_bytes = args
                    .next()
                    .and_then(|v| v.to_str().and_then(|s| s.parse().ok()))
            }
            Some("--pdfium" | "--size" | "--timeout" | "--text-pages") => {
                args.next();
            }
            _ => std::process::exit(2),
        }
    }
    let Some(input) = input else {
        std::process::exit(2)
    };
    let mut calls = input.as_os_str().to_owned();
    calls.push(".calls");
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(PathBuf::from(calls))
    {
        let max = max_bytes.map_or_else(|| "none".to_owned(), |n| n.to_string());
        let _ = writeln!(log, "{} max-bytes={max}", std::process::id());
    }
    let size = std::fs::metadata(&input).map_or(0, |m| m.len());
    if max_bytes.is_some_and(|max| size > max) {
        eprintln!("{size} bytes, more than the cap");
        std::process::exit(6);
    }
    let name = input
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if info {
        return details(&input, &name, text_chars);
    }
    if text {
        return all_text(&input, &name);
    }
    if serve {
        return serve_pages(&name, Duration::from_secs(idle));
    }
    let Some(output) = output else {
        std::process::exit(2)
    };
    if name.contains("crash") {
        std::process::abort();
    }
    if name.contains("hang") {
        std::thread::sleep(Duration::from_secs(60));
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

fn serve_pages(name: &str, idle: Duration) {
    if name.contains("encrypted") {
        eprintln!("password required");
        std::process::exit(4);
    }
    if name.contains("toolarge") {
        std::process::exit(6);
    }
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let sizes: Vec<String> = (0..PAGES).map(|_| "[600,800]".to_owned()).collect();
    writeln!(
        out,
        "{{\"ok\":true,\"protocol\":2,\"pages\":{PAGES},\"sizes\":[{}]}}",
        sizes.join(",")
    )
    .unwrap();
    out.flush().unwrap();
    let last = Arc::new(Mutex::new(Instant::now()));
    let seen = last.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(20));
        if seen.lock().unwrap().elapsed() > idle {
            std::process::exit(0);
        }
    });
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { return };
        *last.lock().unwrap() = Instant::now();
        if line.contains("\"quit\"") {
            return;
        }
        let field = |key: &str| -> Option<u64> {
            let at = line.find(&format!("\"{key}\":"))? + key.len() + 3;
            line[at..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .ok()
        };
        // `outline`: two chapters, a section, a bookmark pointing nowhere, one past the
        // last page, one without a title and one that is not an object.
        if line.contains("\"op\":\"outline\"") {
            if name.contains("nooutline") {
                writeln!(
                    out,
                    "{{\"ok\":false,\"error\":\"bad-request\",\"message\":\"unknown op outline\"}}"
                )
                .unwrap();
            } else {
                writeln!(
                    out,
                    "{{\"ok\":true,\"truncated\":false,\"outline\":[\
                     {{\"title\":\"Chapter 1\",\"depth\":0,\"page\":0}},\
                     {{\"title\":\"Section 1.1\",\"depth\":1,\"page\":1}},\
                     {{\"title\":\"Elsewhere\",\"depth\":1}},\
                     {{\"title\":\"Chapter 2\",\"depth\":0,\"page\":2}},\
                     {{\"title\":\"Too far\",\"depth\":0,\"page\":99}},\
                     {{\"title\":\" \",\"depth\":0,\"page\":1}},\
                     7]}}"
                )
                .unwrap();
            }
            out.flush().unwrap();
            continue;
        }
        // `find`: one good match of term 0, one of a term that wasn't sent, one with a
        // rectangle that isn't four numbers, one out of the page (clamped).
        if line.contains("\"op\":\"find\"") {
            let page = field("page").unwrap_or(0);
            if page as usize >= PAGES {
                writeln!(
                    out,
                    "{{\"ok\":false,\"error\":\"out-of-range\",\"message\":\"no page {page}\"}}"
                )
                .unwrap();
            } else {
                writeln!(
                    out,
                    "{{\"ok\":true,\"page\":{page},\"truncated\":true,\"matches\":[\
                     {{\"term\":0,\"rects\":[[0.1,0.2,0.3,0.25]]}},\
                     {{\"term\":99,\"rects\":[[0.1,0.2,0.3,0.25]]}},\
                     {{\"term\":0,\"rects\":[[0.1,\"x\",0.3,0.25]]}},\
                     {{\"term\":0,\"rects\":[[-1,0.5,2,0.6]]}}]}}"
                )
                .unwrap();
            }
            out.flush().unwrap();
            continue;
        }
        let (Some(page), Some(width)) = (field("page"), field("width")) else {
            writeln!(
                out,
                "{{\"ok\":false,\"error\":\"bad-request\",\"message\":\"?\"}}"
            )
            .unwrap();
            out.flush().unwrap();
            continue;
        };
        if page as usize >= PAGES {
            writeln!(
                out,
                "{{\"ok\":false,\"error\":\"out-of-range\",\"message\":\"no page {page}\"}}"
            )
            .unwrap();
            out.flush().unwrap();
            continue;
        }
        if page == 1 && name.contains("crash") {
            std::process::abort();
        }
        if page == 1 && name.contains("hang") {
            std::thread::sleep(Duration::from_secs(60));
        }
        if page == 1 && name.contains("garbage") {
            writeln!(out, "this is not json").unwrap();
            out.flush().unwrap();
            continue;
        }
        // `wrongpage`: page 1 is answered as page 2 (a confused helper).
        let page = if page == 1 && name.contains("wrongpage") {
            2
        } else {
            page
        };
        let body = format!("page {page} at {width}");
        writeln!(
            out,
            "{{\"ok\":true,\"page\":{page},\"width\":{width},\"height\":{},\"len\":{}}}",
            width * 4 / 3,
            body.len()
        )
        .unwrap();
        out.write_all(body.as_bytes()).unwrap();
        out.flush().unwrap();
        *last.lock().unwrap() = Instant::now();
    }
}

/// `--info`: the fields of an uncompressed PDF's info dictionary (`/Title (…)`), its
/// page objects counted, and `text page <n>` per page when text is asked for.
fn details(input: &std::path::Path, name: &str, text_chars: usize) {
    if name.contains("crash") {
        std::process::abort();
    }
    if name.contains("hang") {
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    if name.contains("encrypted") {
        std::process::exit(4);
    }
    let bytes = std::fs::read(input).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), true.into());
    let pages = regex::Regex::new(r"/Type\s*/Page[^s]")
        .unwrap()
        .find_iter(&text)
        .count();
    out.insert("pages".into(), pages.into());
    for (key, field) in [
        ("Title", "title"),
        ("Author", "author"),
        ("Subject", "subject"),
        ("Keywords", "keywords"),
        ("Creator", "creator"),
        ("Producer", "producer"),
    ] {
        let re = regex::Regex::new(&format!(r"/{key}\s*\(([^)]*)\)")).unwrap();
        if let Some(found) = re.captures(&text) {
            out.insert(field.into(), found[1].into());
        }
    }
    if text_chars > 0 {
        let body: String = (1..=pages.min(3))
            .map(|n| format!("text page {n}\n"))
            .collect::<String>()
            .chars()
            .take(text_chars)
            .collect();
        out.insert("text".into(), body.into());
    }
    println!("{}", serde_json::Value::Object(out));
}

/// `--text`: see the module comment.
fn all_text(input: &std::path::Path, name: &str) {
    for (word, code) in [
        ("encrypted", 4),
        ("unreadable", 5),
        ("nolib", 8),
        ("selftimeout", 7),
    ] {
        if name.contains(word) {
            eprintln!("{word}");
            std::process::exit(code);
        }
    }
    // Content-dependent text for the search index tests: one page per `%%page ` line.
    let bytes = std::fs::read(input).unwrap_or_default();
    let given: Vec<String> = String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|l| l.strip_prefix("%%page "))
        .map(|l| format!("{}\n", l.replace("\\n", "\n")))
        .collect();
    let given_outline: Vec<serde_json::Value> = String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|l| l.strip_prefix("%%outline "))
        .filter_map(|l| {
            let mut parts = l.splitn(3, ' ');
            let depth: u32 = parts.next()?.parse().ok()?;
            let page: u32 = parts.next()?.parse().ok()?;
            Some(serde_json::json!({ "title": parts.next()?, "depth": depth, "page": page }))
        })
        .collect();
    let pages: usize = if !given.is_empty() {
        given.len()
    } else if name.contains("many") {
        500
    } else {
        PAGES
    };
    let labels = !name.contains("nolabels");
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut line = |value: serde_json::Value| {
        writeln!(out, "{value}").unwrap();
        out.flush().unwrap();
    };
    line(serde_json::json!({ "ok": true, "pages": pages, "labels": labels }));
    if name.contains("garbage") {
        println!("this is not json");
        return;
    }
    let page = |n: usize| {
        let text = given.get(n).cloned().unwrap_or_else(|| {
            format!(
                "text page {n}
"
            )
        });
        let mut value = serde_json::json!({
            "page": n, "chars": text.chars().count(), "text": text,
        });
        if labels {
            let label = match n {
                0 => "i".to_owned(),
                1 => "ii".to_owned(),
                n => (n - 1).to_string(),
            };
            value["label"] = label.into();
        }
        value
    };
    let order: Vec<usize> = if name.contains("outoforder") {
        let mut order: Vec<usize> = (0..pages).collect();
        order.swap(0, 1);
        order
    } else {
        (0..pages).collect()
    };
    for (i, n) in order.into_iter().enumerate() {
        if i == 0 && name.contains("longline") {
            let text = "x".repeat(9 * 1024 * 1024);
            line(serde_json::json!({ "page": 0, "chars": text.len(), "text": text }));
            continue;
        }
        if i == 0 && name.contains("toomuch") {
            let text = "x".repeat(200_001);
            line(serde_json::json!({ "page": 0, "chars": text.len(), "text": text }));
            continue;
        }
        line(page(n));
        if i == 0 && name.contains("crash") {
            std::process::abort();
        }
        if i == 0 && name.contains("hang") {
            std::thread::sleep(Duration::from_secs(60));
        }
    }
    if name.contains("incomplete") {
        return;
    }
    let outline = if !given_outline.is_empty() {
        serde_json::Value::Array(given_outline)
    } else if labels {
        serde_json::json!([
            { "title": "Chapter 1", "depth": 0, "page": 0 },
            { "title": "Chapter 2", "depth": 0, "page": 1 },
            { "title": "Section 2.1", "depth": 1, "page": 2 },
            { "title": "Elsewhere", "depth": 1 },
        ])
    } else {
        serde_json::json!([])
    };
    line(serde_json::json!({ "outline": outline }));
}
