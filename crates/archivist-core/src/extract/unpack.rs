//! RAR and 7z archives are parsed in a helper process, never in the app (design §6.5).
//!
//! unRAR is C++ and allocates the dictionary a header asks for (up to 4 GB); the 7z
//! reader allocates `vec![…; n]` for counts and sizes taken from the header before
//! anything checks them. A failed allocation aborts a Rust process, and `catch_unwind`
//! cannot help, so a 50-byte `.cb7` would take the whole app down. Like PDFium
//! ([`crate::thumbs::render`]), both run in a short-lived helper process instead:
//!
//! - **Which program.** The app and the CLI host the helper themselves: their `main`
//!   calls [`init`] first, which runs the helper when the process was started as one
//!   (first argument [`HELPER_ARG`]) and otherwise registers the running executable as
//!   the helper. Nothing extra is shipped and the helper always matches the app's
//!   version. Tests and embedders can name another program with [`set_helper`] (or
//!   [`HELPER_ENV`]).
//! - **Protocol.** The helper gets the archive path as its last argument and one JSON
//!   request line on stdin (`{"op":"list"|"solid"|"read"|"run","container":"rar"|"7z",
//!   "names":[…],"max":n,"keep":n}`). It answers with one JSON line, followed by the
//!   entries' bytes for `read` and `run` (`{"ok":true,"len":n}` / `{"ok":true,
//!   "entries":[{"name":…,"len":n}]}`), or `{"ok":false,"kind":"bad"|"io","message":…}`.
//! - **Limits on this side.** At most [`MAX_HELPERS`] at once; the helper and anything
//!   it starts are killed after [`TIMEOUT`]; answers larger than the request allows are
//!   refused; the bytes of an entry are taken from the caller's [`ByteBudget`] after the
//!   size line and before they are read. On Windows the helper's Job Object limits it to
//!   [`MEMORY_LIMIT`] of committed memory; on Linux the helper limits its own address
//!   space (`RLIMIT_AS`, twice that). Anything going wrong in the helper is
//!   [`ReadError::Bad`] here (cached like any unreadable file); a timeout or a helper
//!   that cannot start is [`ReadError::Io`] (retried later).
//!
//! Unit tests of this crate run without a helper and parse in-process instead.

use super::{
    archive::{self, Container, Entry},
    ByteBudget, Permit, ReadError,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{mpsc, Condvar, Mutex, RwLock},
    time::Duration,
};

/// First argument that makes [`init`] run the helper instead of the program.
pub const HELPER_ARG: &str = "--archivist-unpack";
/// Environment variable naming a helper program (used when [`set_helper`] was not
/// called; it gets the archive path as its only argument).
pub const HELPER_ENV: &str = "ARCHIVIST_UNPACK_HELPER";
/// Longest one request may take, helper start included.
pub const TIMEOUT: Duration = Duration::from_secs(60);
/// Committed memory the helper may use (Windows Job Object; Linux: twice this of
/// address space). RAR dictionaries above it cannot be read.
pub const MEMORY_LIMIT: u64 = 1024 * 1024 * 1024;
/// Helpers running at the same time.
pub const MAX_HELPERS: usize = 4;
/// Longest answer line (a listing of 100 000 entries with long names fits).
const MAX_LINE: u64 = 64 * 1024 * 1024;
/// Longest request line the helper reads.
const MAX_REQUEST: u64 = 64 * 1024 * 1024;
/// Stderr kept for the log.
const MAX_STDERR: u64 = 16 * 1024;

#[derive(Debug, Clone)]
struct Helper {
    program: PathBuf,
    args: Vec<OsString>,
}

static HELPER: RwLock<Option<Helper>> = RwLock::new(None);

/// Call first thing in `main`. When this process was started as the archive helper
/// (first argument [`HELPER_ARG`]), it serves the one request and exits. Otherwise the
/// running executable becomes the helper for this process's archive reads.
pub fn init() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|a| a == HELPER_ARG) {
        std::process::exit(helper_main(args));
    }
    if let Ok(exe) = std::env::current_exe() {
        set_helper(exe, vec![OsString::from(HELPER_ARG)]);
    }
}

/// Use `program` (started with `args` and then the archive path) as the helper.
pub fn set_helper(program: impl Into<PathBuf>, args: Vec<OsString>) {
    *HELPER.write().unwrap_or_else(|e| e.into_inner()) = Some(Helper {
        program: program.into(),
        args,
    });
}

fn helper() -> Option<Helper> {
    if let Some(helper) = HELPER.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return Some(helper);
    }
    std::env::var_os(HELPER_ENV)
        .filter(|v| !v.is_empty())
        .map(|program| Helper {
            program: program.into(),
            args: Vec::new(),
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Op {
    List,
    Solid,
    Read,
    Run,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Kind {
    #[serde(rename = "rar")]
    Rar,
    #[serde(rename = "7z")]
    SevenZ,
}

impl Kind {
    fn of(container: Container) -> Option<Kind> {
        match container {
            Container::Rar => Some(Kind::Rar),
            Container::SevenZ => Some(Kind::SevenZ),
            Container::Zip => None,
        }
    }

    fn container(self) -> Container {
        match self {
            Kind::Rar => Container::Rar,
            Kind::SevenZ => Container::SevenZ,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Request {
    op: Op,
    container: Kind,
    #[serde(default)]
    names: Vec<String>,
    #[serde(default)]
    max: u64,
    #[serde(default)]
    keep: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct Listed {
    name: String,
    size: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct Part {
    name: String,
    len: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Answer {
    ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    listed: Option<Vec<Listed>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    solid: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    len: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    entries: Option<Vec<Part>>,
}

// ---------------------------------------------------------------------------------
// The helper side.

/// Limit this process's memory where the platform lets a process do it itself.
fn limit_own_memory() {
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    {
        let bytes = (2 * MEMORY_LIMIT) as libc::rlim_t;
        let limit = libc::rlimit {
            rlim_cur: bytes,
            rlim_max: bytes,
        };
        // SAFETY: a plain syscall with a valid pointer to a local struct.
        unsafe {
            libc::setrlimit(libc::RLIMIT_AS, &limit);
        }
    }
}

/// Run the helper: `args` is the archive path; the request comes on stdin. Returns the
/// exit code (0 once an answer was written, 2 for a bad request).
pub fn helper_main(mut args: impl Iterator<Item = OsString>) -> i32 {
    limit_own_memory();
    let Some(path) = args.next().map(PathBuf::from) else {
        eprintln!("archive helper: no archive path");
        return 2;
    };
    let mut line = Vec::new();
    if std::io::stdin()
        .lock()
        .take(MAX_REQUEST)
        .read_until(b'\n', &mut line)
        .is_err()
    {
        return 2;
    }
    let request: Request = match serde_json::from_slice(&line) {
        Ok(request) => request,
        Err(e) => {
            eprintln!("archive helper: bad request: {e}");
            return 2;
        }
    };
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let written = match serve(&path, &request) {
        Ok((answer, payload)) => write_answer(&mut out, &answer, &payload),
        Err(e) => {
            let kind = match e {
                ReadError::Io(_) => "io",
                ReadError::Bad(_) => "bad",
            };
            let answer = Answer {
                kind: Some(kind.into()),
                message: Some(e.to_string()),
                ..Answer::default()
            };
            write_answer(&mut out, &answer, &[])
        }
    };
    i32::from(written.is_err())
}

fn write_answer(out: &mut impl Write, answer: &Answer, payload: &[&[u8]]) -> std::io::Result<()> {
    serde_json::to_writer(&mut *out, answer)?;
    out.write_all(b"\n")?;
    for bytes in payload {
        out.write_all(bytes)?;
    }
    out.flush()
}

type Served = (Answer, Vec<&'static [u8]>);

fn serve(path: &Path, request: &Request) -> Result<Served, ReadError> {
    let container = request.container.container();
    let ok = |answer: Answer| Answer { ok: true, ..answer };
    match request.op {
        Op::List => {
            let listed = archive::local::list(path, container)?
                .into_iter()
                .map(|e| Listed {
                    name: e.name,
                    size: e.size,
                })
                .collect();
            Ok((
                ok(Answer {
                    listed: Some(listed),
                    ..Answer::default()
                }),
                Vec::new(),
            ))
        }
        Op::Solid => Ok((
            ok(Answer {
                solid: Some(archive::local::is_solid(path, container)?),
                ..Answer::default()
            }),
            Vec::new(),
        )),
        Op::Read => {
            let name = request.names.first().map(String::as_str).unwrap_or("");
            let bytes = archive::local::read(path, container, name, request.max)?;
            let len = bytes.len() as u64;
            // The process ends right after writing: leaking the buffer saves a copy.
            let bytes: &'static [u8] = Vec::leak(bytes);
            Ok((
                ok(Answer {
                    len: Some(len),
                    ..Answer::default()
                }),
                vec![bytes],
            ))
        }
        Op::Run => {
            let wanted: Vec<&str> = request.names.iter().map(String::as_str).collect();
            let run =
                archive::local::read_run(path, container, &wanted, request.max, request.keep)?;
            let mut parts = Vec::with_capacity(run.len());
            let mut payload = Vec::with_capacity(run.len());
            for (name, bytes) in run {
                parts.push(Part {
                    name,
                    len: bytes.len() as u64,
                });
                payload.push(&*Vec::leak(bytes));
            }
            Ok((
                ok(Answer {
                    entries: Some(parts),
                    ..Answer::default()
                }),
                payload,
            ))
        }
    }
}

// ---------------------------------------------------------------------------------
// The app side.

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

fn io_error(kind: std::io::ErrorKind, message: impl Into<String>) -> ReadError {
    ReadError::Io(std::io::Error::new(kind, message.into()))
}

/// Run one request and hand the answer (and the helper's stdout, positioned at the
/// payload) to `take`, which reads the payload. The helper is killed after [`TIMEOUT`]
/// whatever `take` is doing.
fn call<T>(
    helper: &Helper,
    path: &Path,
    request: &Request,
    take: impl FnOnce(Answer, &mut dyn Read) -> Result<T, ReadError>,
) -> Result<T, ReadError> {
    let _slot = Slot::acquire();
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let mut command = Command::new(&helper.program);
    command
        .args(&helper.args)
        .arg(&path)
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    crate::providers::tree::configure(&mut command);
    let mut child = command.spawn().map_err(|e| {
        io_error(
            e.kind(),
            format!(
                "cannot start the archive helper {}: {e}",
                helper.program.display()
            ),
        )
    })?;
    // Limits first, then the request: the helper does nothing before it reads it.
    let mut tree = crate::providers::tree::Tree::attach_limited(&child, Some(MEMORY_LIMIT));
    let stderr = child.stderr.take().expect("piped");
    let (err_tx, err_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut stderr = stderr;
        let _ = (&mut stderr).take(MAX_STDERR).read_to_end(&mut bytes);
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        let _ = err_tx.send(bytes);
    });
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        let timed_out = matches!(
            done_rx.recv_timeout(TIMEOUT),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        if timed_out {
            tree.kill();
        }
        (tree, timed_out)
    });
    let result = (|| {
        let mut stdin = child.stdin.take().expect("piped");
        let mut line = serde_json::to_vec(request).map_err(|e| ReadError::Bad(e.to_string()))?;
        line.push(b'\n');
        // A helper that died at once closes the pipe: reported from its status below.
        let _ = stdin.write_all(&line);
        drop(stdin);
        let mut stdout = BufReader::new(child.stdout.take().expect("piped"));
        let mut answer = Vec::new();
        (&mut stdout)
            .take(MAX_LINE)
            .read_until(b'\n', &mut answer)
            .map_err(ReadError::Io)?;
        if !answer.ends_with(b"\n") {
            return Ok(None);
        }
        let answer: Answer = serde_json::from_slice(&answer)
            .map_err(|e| ReadError::Bad(format!("archive helper: unreadable answer: {e}")))?;
        take(answer, &mut stdout).map(Some)
    })();
    let _ = done_tx.send(());
    let (mut tree, timed_out) = watchdog
        .join()
        .unwrap_or_else(|_| (crate::providers::tree::Tree::attach(&child), false));
    // Nothing the helper started outlives the request.
    tree.kill();
    drop(tree);
    let status = child.wait();
    if timed_out {
        return Err(io_error(
            std::io::ErrorKind::TimedOut,
            format!(
                "the archive helper took longer than {} s (stopped)",
                TIMEOUT.as_secs()
            ),
        ));
    }
    match result {
        Ok(Some(value)) => Ok(value),
        Err(e) => Err(e),
        Ok(None) => {
            let stderr = err_rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap_or_default();
            let stderr = String::from_utf8_lossy(&stderr).trim().to_owned();
            let status = match status {
                Ok(status) => status.to_string(),
                Err(e) => e.to_string(),
            };
            tracing::warn!(path = %path.display(), %status, %stderr, "the archive helper stopped on this file");
            Err(ReadError::Bad(format!(
                "reading this archive stopped the archive helper ({status})"
            )))
        }
    }
}

/// The answer's error as a [`ReadError`], or the answer itself.
fn checked(answer: Answer) -> Result<Answer, ReadError> {
    if answer.ok {
        return Ok(answer);
    }
    let message = answer.message.unwrap_or_else(|| "unknown error".into());
    Err(match answer.kind.as_deref() {
        Some("io") => io_error(std::io::ErrorKind::Other, message),
        _ => ReadError::Bad(message),
    })
}

fn unexpected() -> ReadError {
    ReadError::Bad("archive helper: unexpected answer".into())
}

/// Read exactly `len` bytes of payload.
fn payload(from: &mut dyn Read, len: u64) -> Result<Vec<u8>, ReadError> {
    let mut bytes = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
    from.take(len).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != len {
        return Err(ReadError::Bad("archive helper: answer cut short".into()));
    }
    Ok(bytes)
}

/// The helper to use, or (unit tests of this crate only) `None` to parse in-process.
fn helper_or_local() -> Result<Option<Helper>, ReadError> {
    match helper() {
        Some(helper) => Ok(Some(helper)),
        None if cfg!(test) => Ok(None),
        None => Err(io_error(
            std::io::ErrorKind::NotFound,
            "RAR and 7z archives need the archive helper, which is not set up",
        )),
    }
}

fn request(op: Op, container: Container) -> Result<Request, ReadError> {
    let container = Kind::of(container).ok_or_else(|| {
        ReadError::Bad("ZIP archives are read in the app, not by the archive helper".into())
    })?;
    Ok(Request {
        op,
        container,
        names: Vec::new(),
        max: 0,
        keep: 0,
    })
}

pub(super) fn list(path: &Path, container: Container) -> Result<Vec<Entry>, ReadError> {
    let req = request(Op::List, container)?;
    let Some(helper) = helper_or_local()? else {
        return archive::local::list(path, container);
    };
    call(&helper, path, &req, |answer, _| {
        let listed = checked(answer)?.listed.ok_or_else(unexpected)?;
        if listed.len() as u64 > super::MAX_ZIP_ENTRIES {
            return Err(unexpected());
        }
        Ok(listed
            .into_iter()
            .map(|e| Entry {
                name: e.name,
                size: e.size,
            })
            .collect())
    })
}

pub(super) fn is_solid(path: &Path, container: Container) -> Result<bool, ReadError> {
    let req = request(Op::Solid, container)?;
    let Some(helper) = helper_or_local()? else {
        return archive::local::is_solid(path, container);
    };
    call(&helper, path, &req, |answer, _| {
        checked(answer)?.solid.ok_or_else(unexpected)
    })
}

pub(super) fn read<'b>(
    path: &Path,
    container: Container,
    name: &str,
    max: u64,
    budget: Option<&'b ByteBudget>,
) -> Result<(Vec<u8>, Option<Permit<'b>>), ReadError> {
    let mut req = request(Op::Read, container)?;
    req.names = vec![name.to_owned()];
    req.max = max;
    let Some(helper) = helper_or_local()? else {
        let bytes = archive::local::read(path, container, name, max)?;
        let permit = budget.map(|b| b.acquire(bytes.len() as u64));
        return Ok((bytes, permit));
    };
    call(&helper, path, &req, |answer, from| {
        let len = checked(answer)?.len.ok_or_else(unexpected)?;
        if len > max {
            return Err(ReadError::Bad(format!("{name} is larger than {max} bytes")));
        }
        // Taken before the bytes are read (the helper waits on the pipe meanwhile).
        let permit = budget.map(|b| b.acquire(len));
        Ok((payload(from, len)?, permit))
    })
}

pub(super) fn read_run(
    path: &Path,
    container: Container,
    wanted: &[&str],
    max: u64,
    keep: u64,
) -> Result<Vec<(String, Vec<u8>)>, ReadError> {
    let mut req = request(Op::Run, container)?;
    req.names = wanted.iter().map(|n| (*n).to_owned()).collect();
    req.max = max;
    req.keep = keep;
    let Some(helper) = helper_or_local()? else {
        return archive::local::read_run(path, container, wanted, max, keep);
    };
    call(&helper, path, &req, |answer, from| {
        let parts = checked(answer)?.entries.ok_or_else(unexpected)?;
        // The helper stops once `keep` bytes are held: at most one entry more.
        let total = parts.iter().map(|p| p.len).fold(0u64, u64::saturating_add);
        if parts.iter().any(|p| p.len > max) || total > keep.saturating_add(max) {
            return Err(unexpected());
        }
        parts
            .into_iter()
            .map(|p| Ok((p.name, payload(from, p.len)?)))
            .collect()
    })
}
