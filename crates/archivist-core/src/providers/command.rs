//! Command providers: run an executable (argv, no shell) with the [`TagRequest`] as JSON
//! on stdin; it prints a [`TagResponse`] as JSON on stdout. A timeout, output size
//! limits, and a non-zero exit (reported with an excerpt of stderr) bound what it can
//! do to a run.
//!
//! Containment (design §7.3, review D1): the command runs in a fresh empty folder
//! outside the library (`ARCHIVIST_LIBRARY` names the library; arguments naming library
//! paths are passed absolute), with `PYTHONSAFEPATH=1`, `PYTHONDONTWRITEBYTECODE=1` and
//! no `NODE_PATH`, so a stray `json.py` in the library cannot shadow a standard module.
//! The config hash is recomputed right before every start and must still equal the
//! approved one. The command and everything it starts form one unit (a Windows Job
//! Object, a Unix process group) that is killed on timeout and when the command exits.

use super::{config, config::Parsed, http::excerpt, TagProvider, TagRequest, TagResponse, Wants};
use crate::{Error, Result};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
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
        CommandProvider {
            id: id.to_owned(),
            version,
            argv: parsed.def.command.clone(),
            root,
            timeout: Duration::from_secs(parsed.timeout_secs()),
            media_types: parsed.def.media_types.clone(),
            wants: Wants {
                absolute_path: true,
                text_chars: parsed.text_chars(),
                known: parsed.def.send.known,
            },
            table,
            parsed: parsed.clone(),
            approved_hash: approved_hash.to_owned(),
        }
    }

    /// The program: a relative path with a separator (`tools/tag.sh`) is taken from the
    /// library folder; a bare name (`python`) is looked up on `PATH`.
    fn program(&self) -> PathBuf {
        let program = Path::new(&self.argv[0]);
        let has_separator = self.argv[0].contains('/') || self.argv[0].contains('\\');
        if program.is_relative() && has_separator {
            self.root.join(program)
        } else {
            program.to_owned()
        }
    }

    /// The arguments, with relative ones that name a library file or folder made
    /// absolute (the command does not run in the library folder).
    fn args(&self) -> Vec<String> {
        self.argv[1..]
            .iter()
            .map(|arg| {
                let relative = Path::new(arg).is_relative();
                if relative && config::library_path(&self.root, arg).is_some() {
                    self.root.join(arg).to_string_lossy().into_owned()
                } else {
                    arg.clone()
                }
            })
            .collect()
    }

    /// Refuse to start when what would run differs from what was approved (a script
    /// changed after the run began).
    fn check_unchanged(&self) -> Result<()> {
        let now = config::config_hash(
            &self.root,
            &self.id,
            self.table.as_ref(),
            Some(&self.parsed),
        );
        match now {
            Ok(hash) if hash == self.approved_hash => Ok(()),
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
    }

    // SAFETY: a job object handle is a plain kernel handle that any thread of the process
    // may use or close; `Tree` owns it exclusively (the reader keeps one per open PDF
    // behind a mutex).
    unsafe impl Send for Tree {}

    pub(crate) fn configure(_command: &mut std::process::Command) {}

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
                    AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE);
                }
                Tree { job }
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
        let fail = |what: String| Error::Provider(format!("{}: {what}", self.argv[0]));
        // What runs must still be what was approved (closes the gap between the check
        // when the run started and this file).
        self.check_unchanged()?;
        let workdir =
            WorkDir::new().map_err(|e| fail(format!("cannot make a work folder: {e}")))?;
        let mut command = Command::new(self.program());
        command
            .args(self.args())
            .current_dir(&workdir.0)
            .env(LIBRARY_ENV, &self.root)
            .env("PYTHONSAFEPATH", "1")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env_remove("NODE_PATH")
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
        let mut child = command
            .spawn()
            .map_err(|e| fail(format!("cannot start: {e}")))?;
        let mut tree = tree::Tree::attach(&child);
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
                        "no answer within {} s (stopped)",
                        self.timeout.as_secs()
                    )));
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
