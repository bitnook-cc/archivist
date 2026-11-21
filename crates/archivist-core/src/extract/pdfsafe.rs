//! Guards around lopdf, whose object parsers recurse once per nesting level: a file
//! with a few thousand nested `[` or `<<` overflows the stack, which aborts the whole
//! process (`catch_unwind` cannot help). Three layers:
//!
//! 1. [`check_file`]: a bounded, streaming pre-scan of the raw bytes that tracks the
//!    nesting depth of arrays and dictionaries (skipping literal and hex strings,
//!    comments, names and stream bodies) and rejects files nested deeper than
//!    [`MAX_NESTING`] before lopdf sees them. [`guard_object_stream`] does the same for
//!    compressed object streams while lopdf loads them, and [`check_bytes`] for page
//!    content streams.
//! 2. [`on_big_stack`]: lopdf runs on a thread with a [`PARSE_STACK`] stack, so
//!    nesting the scan cannot see (an object hidden inside what looks like a stream)
//!    needs far more levels to overflow.
//! 3. "Attempting" markers ([`crate::attempt`]) around extraction and thumbnails: if
//!    the process still dies while parsing, the file is skipped the next time.

use super::ReadError;
use lopdf::{Document, Object};
use std::{
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

/// Deepest nesting of arrays and dictionaries accepted (real PDFs stay far below 32).
pub(crate) const MAX_NESTING: usize = 256;
/// Stack of the thread lopdf runs on.
pub(crate) const PARSE_STACK: usize = 64 * 1024 * 1024;

/// The keyword that ends a stream body.
const ENDSTREAM: &[u8] = b"endstream";
/// KMP failure table of [`ENDSTREAM`].
const ENDSTREAM_FAIL: [usize; 9] = [0, 0, 0, 0, 0, 0, 1, 0, 0];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Normal,
    Comment,
    Literal {
        depth: u32,
        escape: bool,
    },
    /// Saw `<`: a dictionary (`<<`) or a hex string.
    AfterLt,
    Hex,
    /// Saw `>`: maybe the end of a dictionary.
    AfterGt,
    /// Inside a stream body; `matched` bytes of `endstream` seen.
    Stream {
        matched: usize,
    },
    /// Inside inline image data (content streams: `ID` … `EI`).
    Inline {
        stage: u8,
    },
}

/// What the scanned bytes are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// A whole PDF file: stream bodies are skipped.
    File,
    /// Decompressed object stream data (no streams inside).
    Objects,
    /// A page content stream: inline image data is skipped.
    Content,
}

/// Streaming nesting-depth scanner.
struct Scanner {
    mode: Mode,
    state: State,
    depth: usize,
    max_seen: usize,
    token: [u8; 16],
    token_len: usize,
    /// The current token is longer than `token` (so no keyword).
    token_long: bool,
    /// The current token is a name (`/stream` is not the keyword).
    token_name: bool,
}

fn is_whitespace(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'\x0c' | b'\0')
}

fn is_delimiter(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

impl Scanner {
    fn new(mode: Mode) -> Scanner {
        Scanner {
            mode,
            state: State::Normal,
            depth: 0,
            max_seen: 0,
            token: [0; 16],
            token_len: 0,
            token_long: false,
            token_name: false,
        }
    }

    fn open(&mut self) -> Result<(), String> {
        self.depth += 1;
        self.max_seen = self.max_seen.max(self.depth);
        if self.depth > MAX_NESTING {
            return Err(format!(
                "skipped: PDF objects nested deeper than {MAX_NESTING} levels"
            ));
        }
        Ok(())
    }

    fn close(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// End the current token; act on keywords.
    fn end_token(&mut self) {
        let keyword = !self.token_long && !self.token_name;
        let token = &self.token[..self.token_len];
        if keyword {
            match token {
                b"stream" if self.mode == Mode::File => {
                    self.state = State::Stream { matched: 0 };
                }
                b"ID" if self.mode == Mode::Content => self.state = State::Inline { stage: 1 },
                // Every indirect object is parsed on its own: unbalanced brackets in a
                // damaged object do not carry over to the next.
                b"obj" | b"endobj" if self.mode != Mode::Content => self.depth = 0,
                _ => {}
            }
        }
        self.token_len = 0;
        self.token_long = false;
        self.token_name = false;
    }

    fn feed(&mut self, bytes: &[u8]) -> Result<(), String> {
        for &b in bytes {
            self.byte(b)?;
        }
        Ok(())
    }

    fn byte(&mut self, b: u8) -> Result<(), String> {
        loop {
            match self.state {
                State::Normal => {
                    if !is_whitespace(b) && !is_delimiter(b) {
                        if self.token_len < self.token.len() {
                            self.token[self.token_len] = b;
                            self.token_len += 1;
                        } else {
                            self.token_long = true;
                        }
                        return Ok(());
                    }
                    if self.token_len > 0 || self.token_long || self.token_name {
                        self.end_token();
                        if self.state != State::Normal {
                            // A stream body or inline image starts after its keyword.
                            return Ok(());
                        }
                    }
                    match b {
                        b'%' => self.state = State::Comment,
                        b'(' => {
                            self.state = State::Literal {
                                depth: 1,
                                escape: false,
                            }
                        }
                        b'<' => self.state = State::AfterLt,
                        b'>' => self.state = State::AfterGt,
                        b'[' => self.open()?,
                        b']' => self.close(),
                        b'/' => self.token_name = true,
                        _ => {}
                    }
                    return Ok(());
                }
                State::Comment => {
                    if b == b'\r' || b == b'\n' {
                        self.state = State::Normal;
                    }
                    return Ok(());
                }
                State::Literal { depth, escape } => {
                    self.state = if escape {
                        State::Literal {
                            depth,
                            escape: false,
                        }
                    } else {
                        match b {
                            b'\\' => State::Literal {
                                depth,
                                escape: true,
                            },
                            b'(' => State::Literal {
                                depth: depth.saturating_add(1),
                                escape: false,
                            },
                            b')' if depth <= 1 => State::Normal,
                            b')' => State::Literal {
                                depth: depth - 1,
                                escape: false,
                            },
                            _ => State::Literal { depth, escape },
                        }
                    };
                    return Ok(());
                }
                State::AfterLt => {
                    if b == b'<' {
                        self.state = State::Normal;
                        return self.open();
                    }
                    self.state = State::Hex;
                    continue;
                }
                State::Hex => {
                    if b == b'>' {
                        self.state = State::Normal;
                    }
                    return Ok(());
                }
                State::AfterGt => {
                    self.state = State::Normal;
                    if b == b'>' {
                        self.close();
                        return Ok(());
                    }
                    continue;
                }
                State::Stream { mut matched } => {
                    loop {
                        if b == ENDSTREAM[matched] {
                            matched += 1;
                            break;
                        }
                        if matched == 0 {
                            break;
                        }
                        matched = ENDSTREAM_FAIL[matched - 1];
                    }
                    self.state = if matched == ENDSTREAM.len() {
                        State::Normal
                    } else {
                        State::Stream { matched }
                    };
                    return Ok(());
                }
                State::Inline { stage } => {
                    // Looking for whitespace, `E`, `I`, then whitespace or a delimiter.
                    self.state = match (stage, b) {
                        (1, b'E') => State::Inline { stage: 2 },
                        (2, b'I') => State::Inline { stage: 3 },
                        (3, b) if is_whitespace(b) || is_delimiter(b) => {
                            self.state = State::Normal;
                            continue;
                        }
                        (_, b) if is_whitespace(b) => State::Inline { stage: 1 },
                        _ => State::Inline { stage: 0 },
                    };
                    return Ok(());
                }
            }
        }
    }
}

/// Reject `bytes` if their arrays and dictionaries nest deeper than [`MAX_NESTING`].
pub(crate) fn check_bytes(bytes: &[u8], mode: Mode) -> Result<(), String> {
    Scanner::new(mode).feed(bytes)
}

/// Reject the PDF at `path` if its arrays and dictionaries nest deeper than
/// [`MAX_NESTING`] (outside stream bodies). Reads the file once in 64 KiB chunks.
pub(crate) fn check_file(path: &Path) -> Result<(), ReadError> {
    let mut reader = BufReader::with_capacity(64 * 1024, File::open(path)?);
    let mut scanner = Scanner::new(Mode::File);
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = match reader.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        scanner.feed(&chunk[..n]).map_err(ReadError::Bad)?;
    }
}

/// Run `f` on a thread with a [`PARSE_STACK`] stack; a panic becomes `Err`.
pub(crate) fn on_big_stack<T: Send>(f: impl FnOnce() -> T + Send) -> Result<T, String> {
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name("archivist-pdf".into())
            .stack_size(PARSE_STACK)
            .spawn_scoped(scope, f)
            .map_err(|e| format!("cannot start the PDF reader: {e}"))?;
        handle.join().map_err(|_| "PDF reader panicked".to_owned())
    })
}

/// For lopdf load filters: an object stream whose objects nest too deeply becomes
/// `null`, so lopdf never parses it.
pub(crate) fn guard_object_stream(object: &mut Object) {
    let Object::Stream(stream) = object else {
        return;
    };
    if !stream.dict.has_type(b"ObjStm") {
        return;
    }
    let ok = match stream.decompressed_content() {
        Ok(data) => check_bytes(&data, Mode::Objects).is_ok(),
        // Not compressed (or with a filter lopdf cannot undo: it then parses nothing).
        Err(_) => check_bytes(&stream.content, Mode::Objects).is_ok(),
    };
    if !ok {
        tracing::debug!("PDF object stream nested too deeply; dropped");
        *object = Object::Null;
    }
}

/// [`check_file`], then lopdf's `load_filtered` (which must be running on a big stack:
/// call inside [`on_big_stack`]).
pub(crate) fn load_filtered(path: &Path, filter: LoadFilter) -> Result<Document, ReadError> {
    check_file(path)?;
    Document::load_filtered(path, filter).map_err(|e| match e {
        lopdf::Error::IO(e) => ReadError::from(e),
        e => ReadError::Bad(e.to_string()),
    })
}

/// A load filter that keeps everything but guards object streams.
pub(crate) fn keep_all(id: (u32, u16), object: &mut Object) -> Option<((u32, u16), Object)> {
    guard_object_stream(object);
    Some((id, object.clone()))
}

/// lopdf's load filter (its alias is private).
pub(crate) type LoadFilter = fn((u32, u16), &mut Object) -> Option<((u32, u16), Object)>;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A one-page PDF with an extra object nested `depth` levels deep (the reviewer's
    /// probe: `[[[…]]]`).
    pub(crate) fn nested_pdf(depth: usize) -> Vec<u8> {
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = vec![];
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>".to_string(),
            format!("{}{}", "[".repeat(depth), "]".repeat(depth)),
        ];
        for (i, o) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n{}\nendobj\n", i + 1, o).as_bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for o in offsets {
            out.extend(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        out
    }

    #[test]
    fn deep_nesting_is_rejected_before_lopdf() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("evil.pdf");
        std::fs::write(&path, nested_pdf(100_000)).unwrap();
        assert!(check_file(&path)
            .unwrap_err()
            .to_string()
            .contains("nested deeper"));
        // The public entry points refuse it too, without crashing.
        assert!(crate::extract::content_signals(&path, "application/pdf").is_err());
        std::fs::write(&path, nested_pdf(2_000)).unwrap();
        assert!(check_file(&path).is_err());
        std::fs::write(&path, nested_pdf(MAX_NESTING + 1)).unwrap();
        assert!(check_file(&path).is_err());
        std::fs::write(&path, nested_pdf(MAX_NESTING)).unwrap();
        assert!(check_file(&path).is_ok());
    }

    #[test]
    fn strings_comments_names_and_streams_do_not_count() {
        let deep = "[".repeat(1000);
        let ok = |text: String| check_bytes(text.as_bytes(), Mode::File).is_ok();
        assert!(ok(format!("1 0 obj ({deep}) endobj")));
        assert!(ok(format!(r"1 0 obj (a\) \( ({deep}) ) endobj")));
        assert!(ok(format!("1 0 obj <5b5b{}> endobj", "5b".repeat(1000))));
        assert!(ok(format!("% {deep}\n1 0 obj [1] endobj")));
        assert!(ok(format!(
            "1 0 obj << /Length 1000 >>\nstream\n{deep}<<<<\nendstream\nendobj"
        )));
        // `endstream` right after a partial match still ends the body (what follows
        // counts again).
        assert!(!ok(format!(
            "1 0 obj <<>>\nstream\nendstrendstream {deep} endobj"
        )));
        assert!(ok(format!(
            "1 0 obj <<>>\nstream\nendstr{deep}endstream endobj"
        )));
        // A name spelled like the keyword is not a stream.
        assert!(!ok(format!("1 0 obj << /stream {deep} >> endobj")));
        assert!(!ok(format!("1 0 obj {} endobj", "<<".repeat(300))));
        // Inline image data in content streams is skipped.
        assert!(check_bytes(format!("BI /W 1 ID {deep} EI Q").as_bytes(), Mode::Content).is_ok());
        assert!(check_bytes(deep.as_bytes(), Mode::Content).is_err());
    }

    #[test]
    fn big_stack_runs_and_catches_panics() {
        assert_eq!(on_big_stack(|| 7).unwrap(), 7);
        assert!(on_big_stack(|| -> i32 { panic!("boom") }).is_err());
    }
}
