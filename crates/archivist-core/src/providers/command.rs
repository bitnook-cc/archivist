//! Command providers: run an executable (argv, no shell) with the [`TagRequest`] as JSON
//! on stdin; it prints a [`TagResponse`] as JSON on stdout. A timeout, output size
//! limits, and a non-zero exit (reported with an excerpt of stderr) bound what it can
//! do to a run.
//!
//! Containment (design §7.3, review D1): the command runs in a fresh empty folder
//! outside the library (`ARCHIVIST_LIBRARY` names the library; arguments naming library
//! paths are passed absolute), with `PYTHONDONTWRITEBYTECODE=1` and no `NODE_PATH`.
//! A script in a folder of its own may import its siblings (that whole folder is part
//! of the approval); one at the top of the library runs with `PYTHONSAFEPATH=1`, so the
//! rest of the library (not hashed) cannot shadow a module. The program is the exact
//! file the approval covers (review P2: Windows' `.exe` rule applied here, the full
//! path passed). The config hash is recomputed right before every start and must still
//! equal the approved one. The command and everything it starts form one unit (a
//! Windows Job Object joined before the command runs, a Unix process group) that is
//! killed on timeout, on cancel and when the command exits.

use super::{config, config::Parsed, http::excerpt, TagProvider, TagRequest, TagResponse, Wants};
use crate::{Error, Result};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

/// Largest stdout accepted.
const MAX_STDOUT: u64 = 4 * 1024 * 1024;
/// Stderr kept for error messages.
const MAX_STDERR: u64 = 64 * 1024;
/// Environment variable naming the library folder for command providers.
pub const LIBRARY_ENV: &str = "ARCHIVIST_LIBRARY";

pub(crate) struct CommandProvider {
    id: String,
    version: String,
    argv: Vec<String>,
    root: PathBuf,
    timeout: Duration,
    media_types: Vec<String>,
    wants: Wants,
    /// Set `PYTHONSAFEPATH=1` (the script sits at the top of the library).
    safe_path: bool,
    /// What was approved: the table, its parse and the hash the approval holds.
    table: Option<toml::Table>,
    parsed: Parsed,
    approved_hash: String,
}

impl CommandProvider {
    pub fn new(
        id: &str,
        version: String,
        root: &Path,
        parsed: &Parsed,
        table: Option<toml::Table>,
        approved_hash: &str,
    ) -> CommandProvider {
        let root = std::path::absolute(root).unwrap_or_else(|_| root.to_owned());
        // A script at the top of the library (listed in `files`) has the whole,
        // unhashed library as its folder: Python must not import siblings from there.
        // Scripts in a folder of their own may (that folder is part of the approval).
        let top_level_script = parsed.def.command.iter().skip(1).any(|arg| {
            config::library_rel(&root, arg).is_some_and(|rel| rel.components().count() == 1)
                && config::library_path(&root, arg).is_some_and(|p| p.is_file())
        });
        CommandProvider {
            id: id.to_owned(),
            version,
            argv: parsed.def.command.clone(),
            root,
            timeout: Duration::from_secs(parsed.timeout_secs()),
            media_types: parsed.def.media_types.clone(),
            wants: super::wants_of(parsed),
            safe_path: top_level_script,
            table,
            parsed: parsed.clone(),
            approved_hash: approved_hash.to_owned(),
        }
    }

    /// The exact file to run (review P2): a bare name (`python`) is left to the
    /// system's `PATH` search; a path in the library is the file the approval hashed
    /// (with Windows' `.exe` rule applied here, so the system adds nothing); an
    /// absolute path elsewhere must exist (the same rule applies).
    fn program(&self) -> Result<PathBuf> {
        let fail = |e: String| Error::Provider(format!("{}: {e}", self.id));
        match config::program_spec(&self.root, &self.argv[0]).map_err(fail)? {
            config::ProgramSpec::Search(name) => Ok(PathBuf::from(name)),
            config::ProgramSpec::Library(rel) => {
                let (runs, _) = config::library_program(&self.root, &rel).map_err(fail)?;
                Ok(self.root.join(runs))
            }
            config::ProgramSpec::External(path) => {
                config::executable(&path, |p| p.is_file()).map_err(fail)
            }
        }
    }

    /// The arguments, with relative ones that name a library file or folder made
    /// absolute (the command does not run in the library folder).
    fn args(&self) -> Vec<String> {
        self.argv[1..]
            .iter()
            .map(|arg| {
                let relative = Path::new(arg).is_relative();
                match config::library_rel(&self.root, arg) {
                    Some(rel) if relative && config::library_path(&self.root, arg).is_some() => {
                        self.root.join(rel).to_string_lossy().into_owned()
                    }
                    _ => arg.clone(),
                }
            })
            .collect()
    }

    /// Refuse to start when what would run differs from what was approved (a script
    /// changed after the run began, or another file would now run in place of the
    /// approved one); returns the program to start.
    fn check_unchanged(&self) -> Result<PathBuf> {
        let now = config::config_hash(
            &self.root,
            &self.id,
            self.table.as_ref(),
            Some(&self.parsed),
        );
        match now {
            Ok(hash) if hash == self.approved_hash => self.program(),
            Ok(_) => Err(Error::Provider(format!(
                "{}: its files changed since it was approved; approve it again",
                self.id
            ))),
            Err(e) => Err(Error::Provider(format!("{}: {e}", self.id))),
        }
    }
}

/// An empty folder the command runs in, removed afterwards.
struct WorkDir(PathBuf);

impl WorkDir {
    fn new() -> std::io::Result<WorkDir> {
        let path = std::env::temp_dir().join(format!(
            "archivist-provider-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir(&path)?;
        Ok(WorkDir(path))
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The command and every process it starts, killed together.
#[cfg(windows)]
pub(crate) mod tree {
    #![allow(unsafe_code)]
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
        },
    };

    /// A Job Object that kills its processes when closed.
    pub(crate) struct Tree {
        job: HANDLE,
        /// The child was put into the job.
        assigned: bool,
    }

    // SAFETY: a job object handle is a plain kernel handle that any thread of the process
    // may use or close; `Tree` owns it exclusively (the reader keeps one per open PDF
    // behind a mutex).
    unsafe impl Send for Tree {}

    pub(crate) fn configure(_command: &mut std::process::Command) {}

    /// Start `command` inside a job before it runs a single instruction (review P9):
    /// created suspended, assigned to the job, then resumed, so not even an early
    /// grandchild escapes. `flags`: the other process creation flags. Refuses to run a
    /// command that could not be contained.
    pub(crate) fn spawn(
        command: &mut std::process::Command,
        flags: u32,
    ) -> std::io::Result<(std::process::Child, Tree)> {
        use std::os::windows::process::CommandExt;
        const CREATE_SUSPENDED: u32 = 0x0000_0004;
        command.creation_flags(flags | CREATE_SUSPENDED);
        let mut child = command.spawn()?;
        let tree = Tree::attach(&child);
        let started = if tree.assigned {
            resume(child.id())
        } else {
            Err(std::io::Error::other(
                "cannot put the command into a job object",
            ))
        };
        if let Err(e) = started {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        Ok((child, tree))
    }

    /// Resume the (suspended) threads of process `pid`.
    fn resume(pid: u32) -> std::io::Result<()> {
        use windows_sys::Win32::{
            Foundation::INVALID_HANDLE_VALUE,
            System::{
                Diagnostics::ToolHelp::{
                    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD,
                    THREADENTRY32,
                },
                Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME},
            },
        };
        // SAFETY: plain Win32 calls; the snapshot and thread handles are closed here,
        // and `entry` outlives the calls that fill it.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error());
            }
            let mut entry = THREADENTRY32 {
                dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
                ..THREADENTRY32::default()
            };
            let mut resumed = 0;
            if Thread32First(snapshot, &mut entry) != 0 {
                loop {
                    if entry.th32OwnerProcessID == pid {
                        let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                        if !thread.is_null() {
                            if ResumeThread(thread) != u32::MAX {
                                resumed += 1;
                            }
                            CloseHandle(thread);
                        }
                    }
                    if Thread32Next(snapshot, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snapshot);
            if resumed == 0 {
                Err(std::io::Error::other("cannot start the command's thread"))
            } else {
                Ok(())
            }
        }
    }

    impl Tree {
        pub(crate) fn attach(child: &std::process::Child) -> Tree {
            Tree::attach_limited(child, None)
        }

        /// [`Tree::attach`], and each process of the job may commit at most `memory`
        /// bytes (an allocation beyond that fails inside the child).
        pub(crate) fn attach_limited(child: &std::process::Child, memory: Option<u64>) -> Tree {
            // SAFETY: plain Win32 calls on a handle we own and the child's live handle;
            // the info struct outlives the call that reads it.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                let mut assigned = false;
                if !job.is_null() {
                    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                    if let Some(memory) = memory {
                        info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
                        info.ProcessMemoryLimit = usize::try_from(memory).unwrap_or(usize::MAX);
                    }
                    SetInformationJobObject(
                        job,
                        JobObjectExtendedLimitInformation,
                        (&raw const info).cast(),
                        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    );
                    assigned = AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) != 0;
                }
                Tree { job, assigned }
            }
        }

        pub(crate) fn kill(&mut self) {
            if !self.job.is_null() {
                // SAFETY: `job` is a valid job handle owned by `self`.
                unsafe {
                    TerminateJobObject(self.job, 1);
                }
            }
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            if !self.job.is_null() {
                // SAFETY: closing the handle we own (kills what is left in the job).
                unsafe {
                    CloseHandle(self.job);
                }
            }
        }
    }
}

/// The command and every process it starts, killed together.
#[cfg(unix)]
pub(crate) mod tree {
    #![allow(unsafe_code)]
    use std::os::unix::process::CommandExt;

    /// The command's own process group.
    pub(crate) struct Tree {
        group: libc::pid_t,
    }

    pub(crate) fn configure(command: &mut std::process::Command) {
        command.process_group(0);
    }

    /// Start `command` in its own process group (set before it runs). `flags` is for
    /// Windows only.
    pub(crate) fn spawn(
        command: &mut std::process::Command,
        _flags: u32,
    ) -> std::io::Result<(std::process::Child, Tree)> {
        configure(command);
        let child = command.spawn()?;
        let tree = Tree::attach(&child);
        Ok((child, tree))
    }

    impl Tree {
        pub(crate) fn attach(child: &std::process::Child) -> Tree {
            Tree {
                group: child.id() as libc::pid_t,
            }
        }

        /// No memory limit from outside on Unix: the archive helper limits itself
        /// (`extract::unpack`).
        pub(crate) fn attach_limited(child: &std::process::Child, _memory: Option<u64>) -> Tree {
            Tree::attach(child)
        }

        pub(crate) fn kill(&mut self) {
            if self.group > 0 {
                // SAFETY: a plain syscall; at worst the group is already gone (ESRCH).
                unsafe {
                    libc::killpg(self.group, libc::SIGKILL);
                }
            }
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            self.kill();
        }
    }
}

#[cfg(not(any(windows, unix)))]
pub(crate) mod tree {
    pub(crate) struct Tree;
    pub(crate) fn configure(_command: &mut std::process::Command) {}
    pub(crate) fn spawn(
        command: &mut std::process::Command,
        _flags: u32,
    ) -> std::io::Result<(std::process::Child, Tree)> {
        Ok((command.spawn()?, Tree))
    }
    impl Tree {
        pub(crate) fn attach(_child: &std::process::Child) -> Tree {
            Tree
        }
        pub(crate) fn attach_limited(_child: &std::process::Child, _memory: Option<u64>) -> Tree {
            Tree
        }
        pub(crate) fn kill(&mut self) {}
    }
}

/// Read at most `limit` bytes, then drain the rest (so the child never blocks on a full
/// pipe). Returns the bytes and whether there was more.
fn read_limited(mut from: impl Read, limit: u64) -> (Vec<u8>, bool) {
    let mut bytes = Vec::new();
    let _ = (&mut from).take(limit).read_to_end(&mut bytes);
    let more = std::io::copy(&mut from, &mut std::io::sink()).unwrap_or(0) > 0;
    (bytes, more)
}

impl TagProvider for CommandProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn accepts(&self, media_type: &str) -> bool {
        self.media_types.is_empty() || self.media_types.iter().any(|m| m == media_type)
    }

    fn wants(&self) -> Wants {
        self.wants
    }

    fn tag(&self, req: &TagRequest) -> Result<TagResponse> {
        self.tag_until(req, &AtomicBool::new(false))
    }

    fn tag_until(&self, req: &TagRequest, cancel: &AtomicBool) -> Result<TagResponse> {
        let fail = |what: String| Error::Provider(format!("{}: {what}", self.argv[0]));
        // What runs must still be what was approved (closes the gap between the check
        // when the run started and this file).
        let program = self.check_unchanged()?;
        let workdir =
            WorkDir::new().map_err(|e| fail(format!("cannot make a work folder: {e}")))?;
        let mut command = Command::new(program);
        command
            .args(self.args())
            .current_dir(&workdir.0)
            .env(LIBRARY_ENV, &self.root)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env_remove("NODE_PATH")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if self.safe_path {
            command.env("PYTHONSAFEPATH", "1");
        } else {
            command.env_remove("PYTHONSAFEPATH");
        }
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let (mut child, mut tree) = tree::spawn(&mut command, CREATE_NO_WINDOW)
            .map_err(|e| fail(format!("cannot start: {e}")))?;
        let input = serde_json::to_vec(req).expect("request serializes");
        let mut stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        // A command that does not read its input closes the pipe: not an error. The
        // threads end once every process holding the pipes is gone (see `tree`).
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
        let (out_tx, out_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = out_tx.send(read_limited(stdout, MAX_STDOUT));
        });
        let (err_tx, err_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = err_tx.send(read_limited(stderr, MAX_STDERR));
        });

        let deadline = Instant::now() + self.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() >= deadline => {
                    // The whole tree: a grandchild must not outlive the timeout.
                    tree.kill();
                    let _ = child.kill();
                    let _ = child.wait();
                    drop(tree);
                    return Err(fail(format!(
                        "{} {} s (stopped)",
                        super::TIMEOUT_MARK,
                        self.timeout.as_secs()
                    )));
                }
                Ok(None) if cancel.load(Ordering::Relaxed) => {
                    // Cancel interrupts the command, not only the next file (review P9).
                    tree.kill();
                    let _ = child.kill();
                    let _ = child.wait();
                    drop(tree);
                    return Err(fail(super::run::STOPPED.into()));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(e) => {
                    tree.kill();
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(fail(e.to_string()));
                }
            }
        };
        // Whatever the command left running goes too, which closes the pipes so the
        // reader threads finish.
        tree.kill();
        drop(tree);
        let grace = Duration::from_secs(2);
        let (stdout, too_long) = out_rx.recv_timeout(grace).unwrap_or_default();
        let (stderr, _) = err_rx.recv_timeout(grace).unwrap_or_default();
        drop(workdir);
        let stderr = String::from_utf8_lossy(&stderr);
        if !status.success() {
            let code = status
                .code()
                .map_or_else(|| "a signal".to_owned(), |c| format!("code {c}"));
            let detail = excerpt(&stderr, 500);
            return Err(fail(if detail.is_empty() {
                format!("exited with {code}")
            } else {
                format!("exited with {code}: {detail}")
            }));
        }
        if too_long {
            return Err(fail(format!("printed more than {MAX_STDOUT} bytes")));
        }
        let text = String::from_utf8_lossy(&stdout);
        TagResponse::from_json(text.trim()).map_err(fail)
    }
}
