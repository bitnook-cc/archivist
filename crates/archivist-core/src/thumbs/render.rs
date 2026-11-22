//! PDF page rendering through the `archivist-render` helper (design §3, "Rendering").
//!
//! PDFs are untrusted and PDFium is C++, so it never runs in this process: the helper
//! (crate `archivist-render`) is started once per file with the PDFium library's path,
//! draws page 1 with its long edge at the asked size and writes a PNG. This side bounds
//! it: at most [`MAX_HELPERS`] at a time, a timeout after which the helper and anything
//! it started are killed (the providers' process tree), and an output size cap. The
//! helper's exit code says what happened (the same codes for `--info`, which reads a
//! PDF's details and text for extraction and look-up excerpts, [`info`]):
//!
//! | code | meaning | here |
//! |---|---|---|
//! | 0 | PNG written | decoded within the usual limits |
//! | 3, 4, 5, 6 | no page, needs a password, PDFium cannot read it, too large | [`Outcome::Declined`] |
//! | 2, 8 | bad arguments, PDFium library not loadable | [`Outcome::Unavailable`] |
//! | 7, our timeout | its own watchdog fired, or ours | [`Outcome::TimedOut`] (tried again later) |
//! | anything else, a signal | it crashed | [`Outcome::Crashed`] |

use super::cover;
use std::{
    ffi::OsString,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{mpsc, Condvar, Mutex},
    time::{Duration, Instant},
};

/// Environment variable naming the helper executable (CLI, tests).
pub const HELPER_ENV: &str = "ARCHIVIST_RENDER_HELPER";
/// Environment variable naming the PDFium library (CLI, tests).
pub const PDFIUM_ENV: &str = "ARCHIVIST_PDFIUM";
/// File name of the PDFium library on this platform.
pub const PDFIUM_LIBRARY: &str = if cfg!(windows) {
    "pdfium.dll"
} else if cfg!(target_os = "macos") {
    "libpdfium.dylib"
} else {
    "libpdfium.so"
};
/// How long one page may take (the helper's own watchdog gets the same).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
/// Largest PDF handed to the helper (covers, details, text excerpts and the reader):
/// 4 GiB.
///
/// PDFium reads a document lazily from disk through a seekable reader (the
/// cross-reference table,
/// then only the objects a page needs), so a big scan costs little more memory than a
/// small one, and it runs out of process with a time limit per page and its process
/// tree killed on a stall. The cap is only a sanity bound, well beyond real books and
/// scans (a 1 000-page 600 dpi scan is around 1–2 GB).
pub const MAX_RENDER_PDF_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Helpers running at the same time (each may hold a page bitmap and PDFium's caches).
pub const MAX_HELPERS: usize = 2;
/// Largest PNG accepted from the helper (a 2048² page is far smaller).
const MAX_OUTPUT_BYTES: u64 = 32 * 1024 * 1024;
/// Stderr kept for the log.
const MAX_STDERR: u64 = 16 * 1024;
/// Extra time over the helper's own watchdog before we kill it.
const KILL_GRACE: Duration = Duration::from_secs(2);

/// File name of the helper executable on this platform (`archivist-render[.exe]`).
pub fn helper_file_name() -> String {
    format!("archivist-render{}", std::env::consts::EXE_SUFFIX)
}

/// Where the page renderer is: the helper executable and the PDFium library it loads.
/// Set on [`super::Thumbs::with_renderer`] or [`crate::Library::set_renderer`];
/// without one, PDFs get no cover, details or text excerpt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderConfig {
    helper: PathBuf,
    pdfium: PathBuf,
    timeout: Duration,
    max_bytes: u64,
}

impl RenderConfig {
    pub fn new(helper: impl Into<PathBuf>, pdfium: impl Into<PathBuf>) -> RenderConfig {
        RenderConfig {
            helper: helper.into(),
            pdfium: pdfium.into(),
            timeout: DEFAULT_TIMEOUT,
            max_bytes: MAX_RENDER_PDF_BYTES,
        }
    }

    /// Largest PDF handed to the helper ([`MAX_RENDER_PDF_BYTES`] unless set; tests
    /// set a small one). Larger files get no rendered cover and do not open in the
    /// reader.
    pub fn with_max_bytes(mut self, max_bytes: u64) -> RenderConfig {
        self.max_bytes = max_bytes;
        self
    }

    /// Per-page time limit (at least a second).
    pub fn with_timeout(mut self, timeout: Duration) -> RenderConfig {
        self.timeout = timeout.max(Duration::from_secs(1));
        self
    }

    /// From [`HELPER_ENV`] and [`PDFIUM_ENV`], when both are set.
    pub fn from_env() -> Option<RenderConfig> {
        let var = |name| std::env::var_os(name).filter(|v| !v.is_empty());
        Some(RenderConfig::new(var(HELPER_ENV)?, var(PDFIUM_ENV)?))
    }

    /// The first of `candidates` (helper, library) whose files both exist.
    pub fn find(candidates: impl IntoIterator<Item = (PathBuf, PathBuf)>) -> Option<RenderConfig> {
        candidates
            .into_iter()
            .find(|(helper, pdfium)| helper.is_file() && pdfium.is_file())
            .map(|(helper, pdfium)| RenderConfig::new(helper, pdfium))
    }

    pub fn helper(&self) -> &Path {
        &self.helper
    }

    pub fn pdfium(&self) -> &Path {
        &self.pdfium
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// Both files exist.
    pub fn is_available(&self) -> bool {
        self.helper.is_file() && self.pdfium.is_file()
    }
}

/// What rendering one page gave.
#[derive(Debug)]
pub(crate) enum Outcome {
    Image(image::DynamicImage),
    /// The helper ran and declined (no page, encrypted, unreadable, too large, or an
    /// unusable image): no rendered cover.
    Declined(String),
    /// It crashed: do not render this file again.
    Crashed(String),
    /// It ran out of time (its watchdog or ours): a slow disk or a busy machine as
    /// much as the file, so it is tried again later, with a longer limit.
    TimedOut(String),
    /// It could not run at all (missing, PDFium not loadable): not the file's fault.
    Unavailable(String),
}

/// What the helper's `--info` mode found in a PDF (see [`info`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct PdfDetails {
    #[serde(default)]
    pub pages: u64,
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    pub creator: Option<String>,
    pub producer: Option<String>,
    /// The text of the first pages, when asked for.
    pub text: Option<String>,
}

/// What reading a PDF's details gave.
#[derive(Debug)]
pub(crate) enum InfoOutcome {
    Details(PdfDetails),
    /// Encrypted, unreadable, too large: the file has no details.
    Declined(String),
    Crashed(String),
    TimedOut(String),
    Unavailable(String),
}

/// Limits the helpers running at once to [`MAX_HELPERS`].
struct Slots {
    busy: Mutex<usize>,
    freed: Condvar,
}

static SLOTS: Slots = Slots {
    busy: Mutex::new(0),
    freed: Condvar::new(),
};

struct Slot;

impl Slot {
    fn acquire() -> Slot {
        let mut busy = SLOTS.busy.lock().unwrap_or_else(|e| e.into_inner());
        while *busy >= MAX_HELPERS {
            busy = SLOTS.freed.wait(busy).unwrap_or_else(|e| e.into_inner());
        }
        *busy += 1;
        Slot
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut busy = SLOTS.busy.lock().unwrap_or_else(|e| e.into_inner());
        *busy -= 1;
        SLOTS.freed.notify_one();
    }
}

/// A file removed when dropped.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// How a run of the helper ended.
enum Ran {
    /// It exited with this code (`None`: a signal); its stdout (at most the asked
    /// cap) and stderr.
    Exited {
        code: Option<i32>,
        stdout: Vec<u8>,
        stderr: String,
    },
    /// We stopped it at the deadline.
    Stopped,
    /// It could not be started or waited for.
    Failed(String),
}

/// Run the helper with `args` (after `--pdfium <lib>`) within `timeout` (its own
/// watchdog gets the same; we kill its process tree [`KILL_GRACE`] later), keeping
/// up to `max_stdout` bytes of its stdout.
fn run_helper(config: &RenderConfig, args: &[OsString], timeout: Duration, max_stdout: u64) -> Ran {
    let _slot = Slot::acquire();
    let temp = std::env::temp_dir();
    let mut command = Command::new(&config.helper);
    command
        .arg("--pdfium")
        .arg(&config.pdfium)
        .args(args)
        .arg("--timeout")
        .arg(timeout.as_secs().max(1).to_string())
        .current_dir(&temp)
        .stdin(Stdio::null())
        .stdout(if max_stdout > 0 {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    crate::providers::tree::configure(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => return Ran::Failed(format!("cannot start {}: {e}", config.helper.display())),
    };
    let mut tree = crate::providers::tree::Tree::attach(&child);
    let drain = |pipe: Option<Box<dyn Read + Send>>, limit: u64| {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = (&mut pipe).take(limit).read_to_end(&mut bytes);
                let _ = std::io::copy(&mut pipe, &mut std::io::sink());
            }
            let _ = tx.send(bytes);
        });
        rx
    };
    let out_rx = drain(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
        max_stdout,
    );
    let err_rx = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
        MAX_STDERR,
    );
    let deadline = Instant::now() + timeout + KILL_GRACE;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                tree.kill();
                let _ = child.kill();
                let _ = child.wait();
                return Ran::Stopped;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => {
                tree.kill();
                let _ = child.kill();
                let _ = child.wait();
                return Ran::Failed(e.to_string());
            }
        }
    };
    // Nothing the helper started outlives it (and the pipes close).
    tree.kill();
    drop(tree);
    let stdout = out_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or_default();
    let stderr = err_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or_default();
    Ran::Exited {
        code: status.code(),
        stdout,
        stderr: String::from_utf8_lossy(&stderr).trim().to_owned(),
    }
}

/// `what`, with the helper's stderr when it said something.
fn because(what: &str, stderr: &str) -> String {
    if stderr.is_empty() {
        what.to_owned()
    } else {
        format!("{what}: {stderr}")
    }
}

/// Render page 1 of `pdf` with its long edge at `px` within `timeout` (the config's,
/// or longer for a file that timed out before).
pub(crate) fn render_within(
    config: &RenderConfig,
    pdf: &Path,
    px: u32,
    timeout: Duration,
) -> Outcome {
    let temp = std::env::temp_dir();
    let output = TempFile(temp.join(format!(
        "archivist-render-{}.png",
        uuid::Uuid::new_v4().simple()
    )));
    let pdf = std::path::absolute(pdf).unwrap_or_else(|_| pdf.to_owned());
    let args: Vec<OsString> = vec![
        "--input".into(),
        pdf.into_os_string(),
        "--output".into(),
        output.0.clone().into_os_string(),
        "--size".into(),
        px.to_string().into(),
        "--max-bytes".into(),
        config.max_bytes.to_string().into(),
    ];
    let (code, stderr) = match run_helper(config, &args, timeout, 0) {
        Ran::Exited { code, stderr, .. } => (code, stderr),
        Ran::Stopped => {
            return Outcome::TimedOut(format!("no page within {} s (stopped)", timeout.as_secs()))
        }
        Ran::Failed(message) => return Outcome::Unavailable(message),
    };
    let why = |what: &str| because(what, &stderr);
    match code {
        Some(0) => match read_output(&output.0) {
            Ok(image) => Outcome::Image(image),
            Err(e) => Outcome::Declined(format!("unusable page image: {e}")),
        },
        Some(3) => Outcome::Declined(why("no pages")),
        Some(4) => Outcome::Declined(why("encrypted")),
        Some(5) => Outcome::Declined(why("not readable")),
        Some(6) => Outcome::Declined(why("too large")),
        Some(2) => Outcome::Unavailable(why("helper refused its arguments")),
        Some(8) => Outcome::Unavailable(why("PDFium could not be loaded")),
        Some(7) => Outcome::TimedOut(why("timed out")),
        Some(code) => Outcome::Crashed(why(&format!("exited with code {code}"))),
        None => Outcome::Crashed(why("killed by a signal")),
    }
}

/// Largest `--info` answer accepted (metadata fields are capped by the helper, the text
/// by what was asked).
const MAX_INFO_BYTES: u64 = 1024 * 1024;

/// The details of `pdf` (title, author, …, page count) and, when `text_chars` is above
/// 0, the text of its first `text_pages` pages, read by the helper's `--info` mode.
pub(crate) fn info(
    config: &RenderConfig,
    pdf: &Path,
    text_pages: u32,
    text_chars: usize,
) -> InfoOutcome {
    let pdf = std::path::absolute(pdf).unwrap_or_else(|_| pdf.to_owned());
    let args: Vec<OsString> = vec![
        "--info".into(),
        "--input".into(),
        pdf.into_os_string(),
        "--max-bytes".into(),
        config.max_bytes.to_string().into(),
        "--text-pages".into(),
        text_pages.to_string().into(),
        "--text-chars".into(),
        text_chars.to_string().into(),
    ];
    let limit = MAX_INFO_BYTES.max(text_chars as u64 * 4 + 64 * 1024);
    let (code, stdout, stderr) = match run_helper(config, &args, config.timeout, limit + 1) {
        Ran::Exited {
            code,
            stdout,
            stderr,
        } => (code, stdout, stderr),
        Ran::Stopped => {
            return InfoOutcome::TimedOut(format!(
                "no answer within {} s (stopped)",
                config.timeout.as_secs()
            ))
        }
        Ran::Failed(message) => return InfoOutcome::Unavailable(message),
    };
    let why = |what: &str| because(what, &stderr);
    match code {
        Some(0) if stdout.len() as u64 > limit => {
            InfoOutcome::Crashed("the answer is too long".into())
        }
        Some(0) => match serde_json::from_slice::<PdfDetails>(&stdout) {
            Ok(details) => InfoOutcome::Details(details),
            Err(e) => InfoOutcome::Crashed(format!("unreadable answer: {e}")),
        },
        Some(3) => InfoOutcome::Details(PdfDetails::default()),
        Some(4) => InfoOutcome::Declined(why("encrypted")),
        Some(5) => InfoOutcome::Declined(why("not readable")),
        Some(6) => InfoOutcome::Declined(why("too large")),
        Some(2) => InfoOutcome::Unavailable(why("helper refused its arguments")),
        Some(8) => InfoOutcome::Unavailable(why("PDFium could not be loaded")),
        Some(7) => InfoOutcome::TimedOut(why("timed out")),
        Some(code) => InfoOutcome::Crashed(why(&format!("exited with code {code}"))),
        None => InfoOutcome::Crashed(why("killed by a signal")),
    }
}

fn read_output(path: &Path) -> Result<image::DynamicImage, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_OUTPUT_BYTES {
        return Err(format!("{size} bytes"));
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    cover::decode(&bytes, Some(image::ImageFormat::Png))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    #[test]
    fn at_most_two_helpers_run_at_once() {
        let running = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let threads: Vec<_> = (0..6)
            .map(|_| {
                let (running, peak) = (running.clone(), peak.clone());
                std::thread::spawn(move || {
                    let _slot = Slot::acquire();
                    let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(30));
                    running.fetch_sub(1, Ordering::SeqCst);
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert!(peak.load(Ordering::SeqCst) <= MAX_HELPERS);
    }

    #[test]
    fn a_missing_helper_is_unavailable_not_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        let config = RenderConfig::new(dir.path().join("nope.exe"), dir.path().join("x"));
        assert!(!config.is_available());
        let pdf = dir.path().join("a.pdf");
        std::fs::write(&pdf, b"%PDF-1.4").unwrap();
        assert!(matches!(
            render_within(&config, &pdf, 512, config.timeout()),
            Outcome::Unavailable(_)
        ));
    }

    #[test]
    fn config_from_candidates_and_timeout_floor() {
        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join(helper_file_name());
        let lib = dir.path().join(PDFIUM_LIBRARY);
        std::fs::write(&helper, b"").unwrap();
        assert_eq!(
            RenderConfig::find([(helper.clone(), lib.clone())]),
            None,
            "the library is missing"
        );
        std::fs::write(&lib, b"").unwrap();
        let found = RenderConfig::find([
            (dir.path().join("gone"), lib.clone()),
            (helper.clone(), lib.clone()),
        ])
        .unwrap();
        assert_eq!(found.helper(), helper);
        assert!(found.is_available());
        let quick = found.with_timeout(Duration::ZERO);
        assert_eq!(quick.timeout(), Duration::from_secs(1));
    }
}
