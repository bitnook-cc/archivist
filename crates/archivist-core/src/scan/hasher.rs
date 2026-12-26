//! Hashing file contents (BLAKE3) and sniffing their media type.

use crate::hash::ContentHash;
use std::{
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

/// Files at least this big are hashed on all cores (BLAKE3's `update_rayon`); smaller
/// ones are hashed in parallel with each other instead. Files are streamed, never
/// memory-mapped: a file truncated while mapped would crash the process (SIGBUS).
const PARALLEL_FROM: u64 = 16 * 1024 * 1024;
/// Read buffer. The cancel flag is checked before each read, so a cancel takes effect
/// within one buffer even inside a file of many gigabytes (or on a slow disk).
const CHUNK: usize = 4 * 1024 * 1024;
/// Bytes read from the start of a file for content sniffing.
const SNIFF_LEN: usize = 8192;

/// Videos at least this big are fingerprinted instead of read whole ([`sample`]): a
/// folder of movies is terabytes, and reading it all would take days.
const SAMPLE_FROM: u64 = 64 * 1024 * 1024;
/// Pieces of a video read for its fingerprint, spread evenly from its start to its end.
const SAMPLES: u64 = 16;
/// Bytes per piece.
const SAMPLE_LEN: usize = 1024 * 1024;
/// Keeps a fingerprint from ever equalling the hash of some file's whole content.
/// Changing it, or the numbers above, makes every large video a new file.
const SAMPLE_TAG: &[u8] = b"archivist video fingerprint 1\0";

/// Result of hashing one file.
#[derive(Debug, Clone)]
pub(crate) struct Hashed {
    pub hash: ContentHash,
    /// The file's size.
    pub size: u64,
    pub media_type: String,
}

/// Hash the file at `path` (a large video: its fingerprint, [`SAMPLE_FROM`]) and sniff its media type (falling back to the extension).
/// Fails if the file changed while it was read (size or modification time differ
/// afterwards), so a half-written file is never recorded; the next scan retries.
pub(crate) fn hash_file(path: &Path) -> io::Result<Hashed> {
    let never = AtomicBool::new(false);
    hash_file_until(path, &never).map(|hashed| hashed.expect("not cancelled"))
}

/// [`hash_file`] that stops between chunks once `cancel` is set: `Ok(None)`, nothing
/// hashed.
pub(crate) fn hash_file_until(path: &Path, cancel: &AtomicBool) -> io::Result<Option<Hashed>> {
    // Never download an online-only file to hash it (review C13).
    let mut file = crate::cloud::open_local(path)?;
    let before = file.metadata()?;
    let mut head = vec![0u8; SNIFF_LEN];
    let head_len = read_up_to(&mut file, &mut head)?;
    head.truncate(head_len);

    let mut hasher = blake3::Hasher::new();
    let size = if before.len() >= SAMPLE_FROM && is_video(&head) {
        if !sample(&mut file, &mut hasher, before.len(), cancel)? {
            return Ok(None);
        }
        before.len()
    } else {
        hasher.update(&head);
        if !stream(&mut file, &mut hasher, before.len(), cancel)? {
            return Ok(None);
        }
        hasher.count()
    };
    let after = std::fs::metadata(path)?;
    if after.len() != before.len()
        || after.len() != size
        || after.modified().ok() != before.modified().ok()
    {
        return Err(io::Error::other(
            "the file was changing while it was read; it will be retried",
        ));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    Ok(Some(Hashed {
        hash: hasher.finalize().into(),
        size,
        media_type: media_type(&head, ext),
    }))
}

/// The hash of all of the file at `path`, a large video too: for checking a copy.
pub(crate) fn hash_whole(path: &Path) -> io::Result<ContentHash> {
    let mut file = crate::cloud::open_local(path)?;
    let len = file.metadata()?.len();
    let mut hasher = blake3::Hasher::new();
    stream(&mut file, &mut hasher, len, &AtomicBool::new(false))?;
    Ok(hasher.finalize().into())
}

/// Fingerprint a video of `len` bytes: its size and [`SAMPLES`] pieces of it. An edit
/// that keeps the size and falls between the pieces goes unnoticed; every real
/// re-encode, cut or tag edit changes the size or the first piece. `false` when `cancel`
/// was set first.
fn sample(
    file: &mut (impl Read + Seek),
    hasher: &mut blake3::Hasher,
    len: u64,
    cancel: &AtomicBool,
) -> io::Result<bool> {
    hasher.update(SAMPLE_TAG);
    hasher.update(&len.to_le_bytes());
    let mut buffer = vec![0u8; SAMPLE_LEN];
    let last = len - SAMPLE_LEN as u64;
    for i in 0..SAMPLES {
        if cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        file.seek(SeekFrom::Start(last / (SAMPLES - 1) * i))?;
        let n = read_up_to(file, &mut buffer)?;
        hasher.update(&buffer[..n]);
    }
    // The very end, where the pieces' rounding stops short.
    file.seek(SeekFrom::Start(last))?;
    let n = read_up_to(file, &mut buffer)?;
    hasher.update(&buffer[..n]);
    Ok(true)
}

/// Media type of a transport stream (`.ts`, `.m2ts`), which `infer` does not know: a
/// sync byte every 188 bytes, or every 192 after a time code.
fn is_transport_stream(head: &[u8]) -> bool {
    let synced = |start: usize, step: usize| {
        head.len() > start + 4 * step && (0..5).all(|i| head[start + i * step] == 0x47)
    };
    synced(0, 188) || synced(4, 192)
}

/// Whether content starting with `head` is a video, whatever the file is called (a file
/// renamed must keep its hash).
fn is_video(head: &[u8]) -> bool {
    is_transport_stream(head)
        || infer::get(head).is_some_and(|kind| kind.mime_type().starts_with("video/"))
}

/// Hash the rest of `reader` (about `len` bytes) into `hasher`, one [`CHUNK`] at a
/// time; `false` when `cancel` was set first.
fn stream(
    reader: &mut impl Read,
    hasher: &mut blake3::Hasher,
    len: u64,
    cancel: &AtomicBool,
) -> io::Result<bool> {
    let parallel = len >= PARALLEL_FROM;
    let size = usize::try_from(len).unwrap_or(CHUNK).saturating_add(1);
    let mut buffer = vec![0u8; size.clamp(SNIFF_LEN, CHUNK)];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let n = read_up_to(reader, &mut buffer)?;
        if n == 0 {
            return Ok(true);
        }
        if parallel {
            hasher.update_rayon(&buffer[..n]);
        } else {
            hasher.update(&buffer[..n]);
        }
    }
}

fn read_up_to(file: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// Media type from content, refined by extension where the content only reveals a
/// generic container (a CBZ is a ZIP), and from the extension alone when the content
/// is not recognized.
pub(crate) fn media_type(head: &[u8], ext: &str) -> String {
    // A comic archive is typed by the container it really is (a `.cbr` that is a ZIP
    // is a CBZ), whatever its extension says.
    if matches!(ext.to_ascii_lowercase().as_str(), "cbz" | "cbr" | "cb7") {
        use crate::extract::archive::{container_of, Container};
        match container_of(head) {
            Some(Container::Zip) => return crate::extract::COMIC_ZIP.to_owned(),
            Some(Container::Rar) => return crate::extract::COMIC_RAR.to_owned(),
            Some(Container::SevenZ) => return crate::extract::COMIC_7Z.to_owned(),
            None => {}
        }
    }
    if is_transport_stream(head) {
        return "video/mp2t".to_owned();
    }
    let by_ext = media_type_for_extension(ext);
    match infer::get(head) {
        Some(kind) => match by_ext {
            Some((specific, Some(container))) if container == kind.mime_type() => {
                specific.to_owned()
            }
            _ => kind.mime_type().to_owned(),
        },
        None => by_ext
            .map_or("application/octet-stream", |(m, _)| m)
            .to_owned(),
    }
}

/// `(media type, container it is a specialization of)` for known extensions.
fn media_type_for_extension(ext: &str) -> Option<(&'static str, Option<&'static str>)> {
    const ZIP: Option<&str> = Some("application/zip");
    const RAR: Option<&str> = Some("application/vnd.rar");
    const SEVEN_Z: Option<&str> = Some("application/x-7z-compressed");
    let found = match ext.to_ascii_lowercase().as_str() {
        "cbz" => ("application/vnd.comicbook+zip", ZIP),
        "cbr" => ("application/vnd.comicbook-rar", RAR),
        "cb7" => ("application/x-cb7", SEVEN_Z),
        "epub" => ("application/epub+zip", ZIP),
        "pdf" => ("application/pdf", None),
        "mobi" => ("application/x-mobipocket-ebook", None),
        "azw3" => ("application/vnd.amazon.ebook", None),
        "zip" => ("application/zip", None),
        "txt" => ("text/plain", None),
        "md" => ("text/markdown", None),
        "json" => ("application/json", None),
        "xml" => ("application/xml", None),
        "html" | "htm" => ("text/html", None),
        "png" => ("image/png", None),
        "jpg" | "jpeg" => ("image/jpeg", None),
        "webp" => ("image/webp", None),
        // Subtitles, and details beside a video (XML or a release group's text).
        "srt" => ("application/x-subrip", None),
        "ass" | "ssa" => ("text/x-ssa", None),
        "vtt" => ("text/vtt", None),
        "nfo" => ("text/x-nfo", None),
        _ => return None,
    };
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The start of a Matroska file.
    const MKV: &[u8] = b"\x1a\x45\xdf\xa3\x93\x42\x82\x88matroska\x42\x87\x81\x01";

    #[test]
    fn a_large_video_is_fingerprinted_by_its_content() {
        let dir = tempfile::tempdir().unwrap();
        // Sparse: 65 MB on paper.
        let write = |name: &str, head: &[u8], at: u64, byte: &[u8]| {
            use std::io::Write;
            let path = dir.path().join(name);
            let mut f = std::fs::File::create(&path).unwrap();
            f.write_all(head).unwrap();
            f.set_len(SAMPLE_FROM + SAMPLE_LEN as u64).unwrap();
            f.seek(SeekFrom::Start(at)).unwrap();
            f.write_all(byte).unwrap();
            drop(f);
            path
        };
        let plain = write("a.mkv", MKV, 100, b"x");
        let hash = |p: &Path| hash_file(p).unwrap().hash;
        assert_ne!(hash(&plain), hash_whole(&plain).unwrap(), "fingerprinted");
        assert_eq!(
            hash_file(&plain).unwrap().size,
            SAMPLE_FROM + SAMPLE_LEN as u64
        );
        // The name plays no part; the start, the end and the size do.
        assert_eq!(hash(&plain), hash(&write("b.bin", MKV, 100, b"x")));
        assert_ne!(hash(&plain), hash(&write("c.mkv", MKV, 100, b"y")));
        let end = SAMPLE_FROM + SAMPLE_LEN as u64 - 1;
        assert_ne!(
            hash(&write("d.mkv", MKV, end, b"x")),
            hash(&write("e.mkv", MKV, end, b"y"))
        );
        // Anything else is read whole, and so is a small video.
        let other = write("f.mkv", b"not a video", 5_500_000, b"x");
        assert_eq!(hash(&other), hash_whole(&other).unwrap());
        let small = dir.path().join("g.mkv");
        std::fs::write(&small, MKV).unwrap();
        assert_eq!(hash(&small), hash_whole(&small).unwrap());
    }

    #[test]
    fn transport_streams_are_recognized() {
        let mut ts = vec![0u8; 1200];
        for i in 0..6 {
            ts[i * 188] = 0x47;
        }
        assert_eq!(media_type(&ts, "ts"), "video/mp2t");
        assert_eq!(
            media_type(b"const a = 1;", "ts"),
            "application/octet-stream"
        );
        let mut mkv = MKV.to_vec();
        mkv.resize(300, 0);
        assert_eq!(media_type(&mkv, "mkv"), "video/x-matroska");
    }

    #[test]
    fn sniffs_content_and_refines_containers() {
        let zip = b"PK\x03\x04\x14\x00\x00\x00\x08\x00";
        assert_eq!(media_type(zip, "cbz"), "application/vnd.comicbook+zip");
        assert_eq!(media_type(zip, "zip"), "application/zip");
        assert_eq!(media_type(zip, "pdf"), "application/zip");
        assert_eq!(media_type(b"%PDF-1.7\n", "bin"), "application/pdf");
        assert_eq!(media_type(b"hello", "txt"), "text/plain");
        assert_eq!(media_type(b"hello", "weird"), "application/octet-stream");
        // Comic archives by their real container, whatever the extension says.
        let rar4 = b"Rar!\x1a\x07\x00\xcf\x90";
        let rar5 = b"Rar!\x1a\x07\x01\x00\x33";
        let sz = b"7z\xbc\xaf\x27\x1c\x00\x04";
        assert_eq!(media_type(zip, "cbr"), "application/vnd.comicbook+zip");
        assert_eq!(media_type(zip, "CB7"), "application/vnd.comicbook+zip");
        assert_eq!(media_type(rar4, "cbr"), "application/vnd.comicbook-rar");
        assert_eq!(media_type(rar5, "cbz"), "application/vnd.comicbook-rar");
        assert_eq!(media_type(sz, "cbr"), "application/x-cb7");
        assert_eq!(media_type(sz, "cb7"), "application/x-cb7");
        assert_eq!(media_type(rar5, "rar"), "application/vnd.rar");
        assert_eq!(media_type(b"junk", "cbr"), "application/vnd.comicbook-rar");
    }

    #[test]
    fn hashes_small_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.pdf");
        std::fs::write(&path, b"%PDF-1.4 hello").unwrap();
        let hashed = hash_file(&path).unwrap();
        assert_eq!(hashed.hash, blake3::hash(b"%PDF-1.4 hello").into());
        assert_eq!(hashed.size, 14);
        assert_eq!(hashed.media_type, "application/pdf");
    }

    #[test]
    fn large_files_hash_in_chunks_like_a_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.bin");
        let content: Vec<u8> = (0..(PARALLEL_FROM as usize + CHUNK + 12_345))
            .map(|i| (i % 251) as u8)
            .collect();
        std::fs::write(&path, &content).unwrap();
        let hashed = hash_file(&path).unwrap();
        assert_eq!(hashed.hash, blake3::hash(&content).into());
        assert_eq!(hashed.size, content.len() as u64);
    }

    /// An endless file that sets `cancel` on its second read.
    struct Endless<'a> {
        reads: usize,
        cancel: &'a AtomicBool,
    }

    impl Read for Endless<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.reads += 1;
            if self.reads == 2 {
                self.cancel.store(true, Ordering::Relaxed);
            }
            buf.fill(1);
            Ok(buf.len())
        }
    }

    #[test]
    fn a_cancel_stops_a_large_file_within_a_chunk() {
        let cancel = AtomicBool::new(false);
        let mut file = Endless {
            reads: 0,
            cancel: &cancel,
        };
        let mut hasher = blake3::Hasher::new();
        // "1 TB": without the check between chunks this would never return.
        let done = stream(&mut file, &mut hasher, 1 << 40, &cancel).unwrap();
        assert!(!done);
        assert!(hasher.count() <= 2 * CHUNK as u64, "{}", hasher.count());
    }

    #[test]
    fn a_cancelled_hash_stops_between_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        std::fs::write(&path, vec![7u8; CHUNK * 3]).unwrap();
        let cancel = AtomicBool::new(true);
        assert!(hash_file_until(&path, &cancel).unwrap().is_none());
    }
}
