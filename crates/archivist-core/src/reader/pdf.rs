//! PDF pages for the reader, drawn by the `archivist-render` helper in `--serve` mode.
//!
//! PDFium never runs in this process (design §3, "Rendering"): one helper per open
//! document loads PDFium and the file once and draws pages on request over a pipe
//! (the protocol is in `crates/archivist-render/src/serve.rs`). This side bounds it:
//! the helper's size cap ([`RenderConfig::max_bytes`], 4 GiB: PDFium reads lazily
//! from disk) before it starts, a time limit
//! per page after
//! which the helper (and anything it started) is killed, an answer size cap, and a
//! cache of drawn pages per document ([`CACHE_BYTES`]). When the helper crashes on a
//! page (or answers for another page), that page reports [`ReaderError::Crashed`] from then
//! on (it is not tried again) and the next page starts a fresh helper, at most
//! [`MAX_CRASHES`] times per document. A page that runs out of time is not a crash: it
//! reports a timed-out [`ReaderError::Io`] and is drawn again on request with
//! [`SLOW_FACTOR`] times the limit. A helper that left because it was idle
//! (`--idle`) is restarted quietly.

use super::{
    cache::{Bytes, PageCache},
    ReaderError,
};
use crate::{
    providers::tree::{self, Tree},
    thumbs::RenderConfig,
};
use std::{
    collections::HashSet,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        mpsc::{self, Receiver, RecvTimeoutError},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

/// Drawn pages kept per open document.
pub const CACHE_BYTES: u64 = 64 * 1024 * 1024;
/// Helper crashes after which a document stops drawing pages.
pub const MAX_CRASHES: u32 = 3;
/// How much longer a page that ran out of time may take when it is asked for again.
pub const SLOW_FACTOR: u32 = 4;
/// Answers read ahead of the requests waiting for them (each at most
/// [`MAX_PAGE_BYTES`]): the helper waits on the pipe beyond that.
const QUEUED_ANSWERS: usize = 1;
/// The helper leaves after this long without a request (it is restarted on demand).
pub const DEFAULT_IDLE: Duration = Duration::from_secs(300);
/// Narrowest and widest page asked for.
pub const MIN_WIDTH: u32 = 16;
pub const MAX_WIDTH: u32 = 4096;
/// Largest answer accepted (a 4096² JPEG is far smaller).
const MAX_PAGE_BYTES: usize = 64 * 1024 * 1024;
/// Longest answer line read.
const MAX_LINE: u64 = 1024 * 1024;
/// Stderr kept for the log.
const MAX_STDERR: usize = 16 * 1024;
/// Extra time over the helper's own watchdog before we kill it.
const GRACE: Duration = Duration::from_secs(2);

/// Page count and page sizes (points) of an open PDF.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PdfInfo {
    pub pages: usize,
    /// `[width, height]` in points of the first pages (up to 10 000); `[0, 0]` unknown.
    pub sizes: Vec<[f32; 2]>,
}

/// A drawn page: a JPEG.
#[derive(Debug, Clone)]
pub struct RenderedPage {
    pub bytes: Bytes,
    pub width: u32,
    pub height: u32,
}

/// Terms one page search sends at most (the helper refuses more).
pub const MAX_FIND_TERMS: usize = 16;
/// Characters of one term at most (the helper refuses longer ones).
pub const MAX_FIND_TERM_CHARS: usize = 100;
/// Matches kept from one answer (the helper stops at this many too).
pub const MAX_FIND_MATCHES: usize = 256;
/// Rectangles kept per match (a phrase over a few lines has a few).
pub const MAX_MATCH_RECTS: usize = 16;

/// One place a term was found on a page.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PageMatch {
    /// Index into the terms that were sent.
    pub term: usize,
    /// `[left, top, right, bottom]` as fractions (0..1) of the page as it is drawn, from
    /// its top-left corner: they scale with any zoom.
    pub rects: Vec<[f32; 4]>,
}

/// The answer of [`PdfBook::find`]: matches in reading order.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct PageFind {
    pub matches: Vec<PageMatch>,
    /// The helper stopped early (too many matches, or out of its time for the page).
    pub truncated: bool,
}

impl PageFind {
    /// Read the helper's answer, keeping only what is well-formed and within the caps.
    fn from_answer(header: &serde_json::Value, terms: usize) -> PageFind {
        let fraction = |v: &serde_json::Value| {
            v.as_f64()
                .filter(|f| f.is_finite())
                .map(|f| f.clamp(0.0, 1.0) as f32)
        };
        let matches = header["matches"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|m| {
                        let term = usize::try_from(m["term"].as_u64()?).ok()?;
                        if term >= terms {
                            return None;
                        }
                        let rects: Vec<[f32; 4]> = m["rects"]
                            .as_array()?
                            .iter()
                            .filter_map(|r| {
                                let r = r.as_array().filter(|r| r.len() == 4)?;
                                Some([
                                    fraction(&r[0])?,
                                    fraction(&r[1])?,
                                    fraction(&r[2])?,
                                    fraction(&r[3])?,
                                ])
                            })
                            .take(MAX_MATCH_RECTS)
                            .collect();
                        (!rects.is_empty()).then_some(PageMatch { term, rects })
                    })
                    .take(MAX_FIND_MATCHES)
                    .collect()
            })
            .unwrap_or_default();
        PageFind {
            matches,
            truncated: header["truncated"] == true,
        }
    }
}

/// Bookmarks kept from one answer (the helper sends at most 5,000).
pub const MAX_OUTLINE_ITEMS: usize = 5_000;
/// Characters of a bookmark title kept.
pub const MAX_OUTLINE_TITLE: usize = 500;
/// Deepest bookmark level kept (0 is the top).
pub const MAX_OUTLINE_DEPTH: u32 = 16;

/// One bookmark of a PDF's outline, for the reader's contents panel.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct OutlineItem {
    pub title: String,
    /// 0 for the top level.
    pub depth: u32,
    /// The physical page index it points at (0-based), when it points into this
    /// document.
    pub page: Option<usize>,
}

impl OutlineItem {
    /// Read the helper's answer, keeping only well-formed entries within the caps.
    fn from_answer(header: &serde_json::Value, pages: usize) -> Vec<OutlineItem> {
        header["outline"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|e| {
                        let title: String = e["title"]
                            .as_str()?
                            .chars()
                            .filter(|c| !c.is_control())
                            .take(MAX_OUTLINE_TITLE)
                            .collect();
                        let title = title.trim().to_owned();
                        if title.is_empty() {
                            return None;
                        }
                        let depth = u32::try_from(e["depth"].as_u64()?)
                            .ok()?
                            .min(MAX_OUTLINE_DEPTH);
                        let page = e["page"]
                            .as_u64()
                            .and_then(|p| usize::try_from(p).ok())
                            .filter(|p| *p < pages);
                        Some(OutlineItem { title, depth, page })
                    })
                    .take(MAX_OUTLINE_ITEMS)
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// The terms worth searching a page for: trimmed, inner whitespace collapsed, empty and
/// repeated ones (ignoring case) dropped, each cut to [`MAX_FIND_TERM_CHARS`]
/// characters, at most [`MAX_FIND_TERMS`] of them.
pub fn find_terms(terms: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    terms
        .iter()
        .map(|t| {
            t.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(MAX_FIND_TERM_CHARS)
                .collect::<String>()
                .trim()
                .to_owned()
        })
        .filter(|t| !t.is_empty() && seen.insert(t.to_lowercase()))
        .take(MAX_FIND_TERMS)
        .collect()
}

/// One answer from the helper: a header line and, for a page, its bytes.
struct Frame {
    header: serde_json::Value,
    body: Vec<u8>,
}

/// Why a request got no answer.
enum Lost {
    /// The helper ended (exit code, if it is known).
    Gone(Option<i32>),
    TimedOut,
}

/// A running helper.
struct Helper {
    child: Child,
    stdin: Option<ChildStdin>,
    frames: Receiver<Frame>,
    tree: Tree,
    stderr: Arc<Mutex<Vec<u8>>>,
}

impl Helper {
    fn start(
        config: &RenderConfig,
        pdf: &Path,
        idle: Duration,
    ) -> Result<(Helper, PdfInfo), ReaderError> {
        let temp = std::env::temp_dir();
        let mut command = Command::new(config.helper());
        command
            .arg("--pdfium")
            .arg(config.pdfium())
            .arg("--serve")
            .arg("--input")
            .arg(pdf)
            .arg("--max-bytes")
            .arg(config.max_bytes().to_string())
            // Its own watchdog allows a slow page its longer second chance; this side
            // stops ordinary pages sooner (see `PdfBook::page`).
            .arg("--timeout")
            .arg(
                (config.timeout() * SLOW_FACTOR)
                    .as_secs()
                    .max(1)
                    .to_string(),
            )
            .arg("--idle")
            .arg(idle.as_secs().max(1).to_string())
            .current_dir(&temp)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        tree::configure(&mut command);
        let mut child = command.spawn().map_err(|e| {
            ReaderError::Unavailable(format!("cannot start {}: {e}", config.helper().display()))
        })?;
        let tree = Tree::attach(&child);
        let stdout = child.stdout.take().expect("piped");
        let stderr_pipe = child.stderr.take().expect("piped");
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let kept = stderr.clone();
        std::thread::spawn(move || {
            let mut pipe = stderr_pipe;
            let mut chunk = [0u8; 1024];
            while let Ok(n) = pipe.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let mut kept = kept.lock().unwrap_or_else(|e| e.into_inner());
                let room = MAX_STDERR.saturating_sub(kept.len());
                kept.extend_from_slice(&chunk[..n.min(room)]);
            }
        });
        let (tx, frames) = mpsc::sync_channel(QUEUED_ANSWERS);
        std::thread::spawn(move || read_frames(stdout, &tx));
        let mut helper = Helper {
            stdin: child.stdin.take(),
            child,
            frames,
            tree,
            stderr,
        };
        match helper.wait_frame(config.timeout() + GRACE) {
            Ok(hello) if hello.header["ok"] == true => {
                let pages = hello.header["pages"].as_u64().unwrap_or(0) as usize;
                let sizes = hello.header["sizes"]
                    .as_array()
                    .map(|sizes| {
                        sizes
                            .iter()
                            .map(|s| {
                                let n = |i: usize| s[i].as_f64().unwrap_or(0.0) as f32;
                                [n(0), n(1)]
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if pages == 0 {
                    return Err(ReaderError::Unreadable("the document has no pages".into()));
                }
                Ok((helper, PdfInfo { pages, sizes }))
            }
            Ok(_) => Err(ReaderError::Crashed(
                helper.why("the page renderer did not start"),
            )),
            Err(Lost::TimedOut) => Err(ReaderError::Crashed(
                helper.why("the document took too long to open"),
            )),
            Err(Lost::Gone(code)) => Err(helper.opening_failed(code)),
        }
    }

    /// What the helper said on stderr, after `what`.
    fn why(&self, what: &str) -> String {
        let stderr = self.stderr.lock().unwrap_or_else(|e| e.into_inner());
        let text = String::from_utf8_lossy(&stderr);
        let text = text.trim();
        if text.is_empty() {
            what.to_owned()
        } else {
            format!("{what}: {text}")
        }
    }

    /// The helper ended before it opened the document: its exit code says why.
    fn opening_failed(&self, code: Option<i32>) -> ReaderError {
        match code {
            Some(3) => ReaderError::Unreadable("the document has no pages".into()),
            Some(4) => ReaderError::Unreadable("the document is protected by a password".into()),
            Some(5) => ReaderError::Unreadable(self.why("the document can't be read")),
            Some(6) => ReaderError::TooLarge,
            Some(2) | Some(8) => ReaderError::Unavailable(self.why("the page renderer can't run")),
            Some(code) => {
                ReaderError::Crashed(self.why(&format!("the page renderer stopped (code {code})")))
            }
            None => ReaderError::Crashed(self.why("the page renderer stopped")),
        }
    }

    fn wait_frame(&mut self, timeout: Duration) -> Result<Frame, Lost> {
        match self.frames.recv_timeout(timeout) {
            Ok(frame) => Ok(frame),
            Err(RecvTimeoutError::Timeout) => {
                self.kill();
                Err(Lost::TimedOut)
            }
            Err(RecvTimeoutError::Disconnected) => Err(Lost::Gone(self.exit_code())),
        }
    }

    /// The exit code once the helper ended (waits a little; kills it when it doesn't).
    fn exit_code(&mut self) -> Option<i32> {
        let deadline = Instant::now() + GRACE;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return status.code(),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                _ => {
                    self.kill();
                    return None;
                }
            }
        }
    }

    fn request(&mut self, line: &serde_json::Value, timeout: Duration) -> Result<Frame, Lost> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(Lost::Gone(self.exit_code()));
        };
        let mut text = line.to_string();
        text.push('\n');
        if stdin
            .write_all(text.as_bytes())
            .and_then(|()| stdin.flush())
            .is_err()
        {
            return Err(Lost::Gone(self.exit_code()));
        }
        self.wait_frame(timeout)
    }

    fn kill(&mut self) {
        self.tree.kill();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Ask it to leave, then make sure it did.
    fn stop(mut self) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(b"{\"op\":\"quit\"}\n");
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.kill();
    }
}

/// Read answers from the helper's stdout until it closes (or breaks the protocol).
fn read_frames(stdout: impl Read, tx: &mpsc::SyncSender<Frame>) {
    let mut reader = BufReader::new(stdout);
    loop {
        let mut line = Vec::new();
        match (&mut reader).take(MAX_LINE).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let Ok(header) = serde_json::from_slice::<serde_json::Value>(&line) else {
            return; // not the protocol: treated as a crash
        };
        let mut body = Vec::new();
        if let Some(len) = header["len"].as_u64() {
            let Ok(len) = usize::try_from(len) else {
                return;
            };
            if len > MAX_PAGE_BYTES {
                return;
            }
            body.resize(len, 0);
            if reader.read_exact(&mut body).is_err() {
                return;
            }
        }
        if tx.send(Frame { header, body }).is_err() {
            return;
        }
    }
}

struct State {
    helper: Option<Helper>,
    crashes: u32,
    /// Pages the helper crashed on: not tried again unless the reader asks to
    /// ([`PdfBook::allow_retry`]).
    bad: HashSet<usize>,
    /// Pages that ran out of time: asked again with [`SLOW_FACTOR`] times the limit.
    slow: HashSet<usize>,
}

/// An open PDF for the reader: one helper, started when the book opens.
pub struct PdfBook {
    config: RenderConfig,
    path: Mutex<PathBuf>,
    idle: Duration,
    info: PdfInfo,
    state: Mutex<State>,
    /// Pages by (index, width), with their pixel size.
    cache: Mutex<PageCache<(usize, u32), (u32, u32)>>,
    /// The bookmarks, once read.
    outline: Mutex<Option<Vec<OutlineItem>>>,
}

impl std::fmt::Debug for PdfBook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PdfBook")
            .field("path", &self.path)
            .field("pages", &self.info.pages)
            .finish()
    }
}

impl PdfBook {
    /// Open the PDF at `path` with the helper of `config` (it leaves after `idle`
    /// without a request). Refused over the helper's size cap
    /// ([`ReaderError::TooLarge`]). No PDF is parsed in this process (design §6.5): a
    /// helper that overflows its stack only
    /// ends itself, which fails the open ([`ReaderError::Crashed`]) or that page.
    pub fn open(
        config: &RenderConfig,
        path: &Path,
        idle: Duration,
    ) -> Result<PdfBook, ReaderError> {
        if !config.is_available() {
            return Err(ReaderError::Unavailable(
                "the page renderer is not installed".into(),
            ));
        }
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        if std::fs::metadata(&path)?.len() > config.max_bytes() {
            return Err(ReaderError::TooLarge);
        }
        let (helper, info) = Helper::start(config, &path, idle)?;
        Ok(PdfBook {
            config: config.clone(),
            path: Mutex::new(path),
            idle,
            info,
            state: Mutex::new(State {
                helper: Some(helper),
                crashes: 0,
                bad: HashSet::new(),
                slow: HashSet::new(),
            }),
            cache: Mutex::new(PageCache::new(CACHE_BYTES)),
            outline: Mutex::new(None),
        })
    }

    pub fn info(&self) -> &PdfInfo {
        &self.info
    }

    pub fn page_count(&self) -> usize {
        self.info.pages
    }

    /// The file moved (Organize ran while it was open): a restarted helper opens it
    /// there.
    pub fn relocate(&self, path: &Path) {
        *self.path.lock().unwrap_or_else(|e| e.into_inner()) = path.to_owned();
    }

    /// The reader asks for page `n` again (its own second try, or "Try again"): a page
    /// the helper crashed on, or a document it crashed on too often, may start a helper
    /// once more. Another crash refuses it again, so there is never a crash loop.
    pub fn allow_retry(&self, n: usize) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.bad.remove(&n);
        state.crashes = state.crashes.min(MAX_CRASHES - 1);
    }

    /// Whether a helper is running for this document right now.
    pub fn helper_running(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match state.helper.as_mut() {
            Some(h) => matches!(h.child.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// Page `n` (from 0) drawn `width` pixels wide (clamped to
    /// [`MIN_WIDTH`]..[`MAX_WIDTH`]).
    pub fn page(&self, n: usize, width: u32) -> Result<RenderedPage, ReaderError> {
        if n >= self.info.pages {
            return Err(ReaderError::OutOfRange(n));
        }
        let width = width.clamp(MIN_WIDTH, MAX_WIDTH);
        if let Some((bytes, size)) = self.cached(n, width) {
            return Ok(RenderedPage {
                bytes,
                width: size.0,
                height: size.1,
            });
        }
        let request = serde_json::json!({ "op": "render", "page": n, "width": width });
        let frame = self.ask(Some(n), &request)?;
        let w = frame.header["width"].as_u64().unwrap_or(0) as u32;
        let h = frame.header["height"].as_u64().unwrap_or(0) as u32;
        let bytes = Arc::new(frame.body);
        self.remember(n, width, bytes.clone(), (w, h));
        Ok(RenderedPage {
            bytes,
            width: w,
            height: h,
        })
    }

    /// Where `terms` occur on page `n` (from 0): PDFium's own text search on that page
    /// in the helper (design §6.4), case-insensitive. The terms are cleaned and capped
    /// first ([`find_terms`]); when none is left nothing is asked.
    pub fn find(&self, n: usize, terms: &[String]) -> Result<PageFind, ReaderError> {
        if n >= self.info.pages {
            return Err(ReaderError::OutOfRange(n));
        }
        let terms = find_terms(terms);
        if terms.is_empty() {
            return Ok(PageFind::default());
        }
        let request = serde_json::json!({ "op": "find", "page": n, "terms": terms });
        let frame = self.ask(Some(n), &request)?;
        Ok(PageFind::from_answer(&frame.header, terms.len()))
    }

    /// The document's bookmarks (table of contents) in document order, read by the
    /// helper (protocol 6) the first time and kept. A helper that does not know the
    /// request (an older one) answers with an error: no outline.
    pub fn outline(&self) -> Result<Vec<OutlineItem>, ReaderError> {
        if let Some(outline) = self
            .outline
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Ok(outline);
        }
        let frame = self.ask(None, &serde_json::json!({ "op": "outline" }))?;
        let outline = OutlineItem::from_answer(&frame.header, self.info.pages);
        *self.outline.lock().unwrap_or_else(|e| e.into_inner()) = Some(outline.clone());
        Ok(outline)
    }

    /// Send `request` (about page `n`, when it is about a page) and wait for its answer
    /// (`ok: true`), starting the helper again when it left: the crash, time-out and
    /// idle handling every request shares. Only page requests mark a page bad or slow.
    fn ask(&self, page: Option<usize>, request: &serde_json::Value) -> Result<Frame, ReaderError> {
        let n = page.unwrap_or(0);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if page.is_some() && state.bad.contains(&n) {
            return Err(ReaderError::Crashed(
                "this page stopped the page renderer before".into(),
            ));
        }
        let timeout = if page.is_some() && state.slow.contains(&n) {
            self.config.timeout() * SLOW_FACTOR + GRACE
        } else {
            self.config.timeout() + GRACE
        };
        let mut restarted_idle = false;
        loop {
            if state.helper.is_none() {
                if state.crashes >= MAX_CRASHES {
                    return Err(ReaderError::Crashed(
                        "the page renderer stopped too often on this document".into(),
                    ));
                }
                let path = self.path.lock().unwrap_or_else(|e| e.into_inner()).clone();
                match Helper::start(&self.config, &path, self.idle) {
                    Ok((helper, _)) => state.helper = Some(helper),
                    Err(e) => {
                        state.crashes += 1;
                        return Err(e);
                    }
                }
            }
            let helper = state.helper.as_mut().expect("started above");
            let answer = helper.request(request, timeout);
            // An answer for another page breaks the protocol: treated as a crash.
            let answer = match answer {
                Ok(frame)
                    if page.is_some()
                        && frame.header["ok"] == true
                        && frame.header["page"].as_u64() != Some(n as u64) =>
                {
                    helper.kill();
                    Err(Lost::Gone(None))
                }
                other => other,
            };
            match answer {
                Ok(frame) if frame.header["ok"] == true => return Ok(frame),
                Ok(frame) => {
                    let message = frame.header["message"].as_str().unwrap_or("").to_owned();
                    return Err(match frame.header["error"].as_str() {
                        Some("out-of-range") => ReaderError::OutOfRange(n),
                        _ => ReaderError::Unreadable(if message.is_empty() {
                            "this page can't be drawn".into()
                        } else {
                            message
                        }),
                    });
                }
                // It left because it was idle: start it again, once.
                Err(Lost::Gone(Some(0))) if !restarted_idle => {
                    restarted_idle = true;
                    state.helper = None;
                }
                // Out of time (our limit or the helper's own watchdog, exit 7): a slow
                // disk or a busy machine as much as the page. Not a crash: asked again
                // later with a longer limit, and it does not count against the document.
                Err(Lost::TimedOut | Lost::Gone(Some(7))) => {
                    let helper = state.helper.take().expect("present");
                    let why = helper.why("the page took too long to draw; try again");
                    drop(helper);
                    if page.is_some() {
                        state.slow.insert(n);
                    }
                    tracing::info!(page = n, %why, "PDF page not drawn in time");
                    return Err(ReaderError::Io(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        why,
                    )));
                }
                Err(lost) => {
                    let helper = state.helper.take().expect("present");
                    let why = match lost {
                        Lost::TimedOut => helper.why("the page took too long to draw"),
                        Lost::Gone(_) => helper.why("the page renderer stopped on this page"),
                    };
                    drop(helper);
                    state.crashes += 1;
                    if page.is_some() {
                        state.bad.insert(n);
                    }
                    tracing::warn!(page = n, %why, "PDF page not drawn");
                    return Err(ReaderError::Crashed(why));
                }
            }
        }
    }

    fn cached(&self, n: usize, width: u32) -> Option<(Bytes, (u32, u32))> {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(n, width))
    }

    fn remember(&self, n: usize, width: u32, bytes: Bytes, size: (u32, u32)) {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put((n, width), bytes, size);
    }
}

impl Drop for PdfBook {
    fn drop(&mut self) {
        let helper = self
            .state
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .helper
            .take();
        if let Some(helper) = helper {
            helper.stop();
        }
    }
}
