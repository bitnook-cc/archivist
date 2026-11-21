//! Command providers: run an executable (argv, no shell) in the library folder with the
//! [`TagRequest`] as JSON on stdin; it prints a [`TagResponse`] as JSON on stdout. A
//! timeout, output size limits, and a non-zero exit (reported with an excerpt of
//! stderr) bound what it can do to a run.

use super::{config::Parsed, http::excerpt, TagProvider, TagRequest, TagResponse, Wants};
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

pub(crate) struct CommandProvider {
    id: String,
    version: String,
    argv: Vec<String>,
    root: PathBuf,
    timeout: Duration,
    media_types: Vec<String>,
    wants: Wants,
}

impl CommandProvider {
    pub fn new(id: &str, version: String, root: &Path, parsed: &Parsed) -> CommandProvider {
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
        let mut command = Command::new(self.program());
        command
            .args(&self.argv[1..])
            .current_dir(&self.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command
            .spawn()
            .map_err(|e| fail(format!("cannot start: {e}")))?;
        let input = serde_json::to_vec(req).expect("request serializes");
        let mut stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        // A command that does not read its input closes the pipe: not an error.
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
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(fail(format!(
                        "no answer within {} s (stopped)",
                        self.timeout.as_secs()
                    )));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(fail(e.to_string())),
            }
        };
        // A grandchild may hold the pipes open: wait a little, not forever.
        let grace = Duration::from_secs(2);
        let (stdout, too_long) = out_rx.recv_timeout(grace).unwrap_or_default();
        let (stderr, _) = err_rx.recv_timeout(grace).unwrap_or_default();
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
