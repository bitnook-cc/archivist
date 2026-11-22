//! Hashing file contents (BLAKE3) and sniffing their media type.

use crate::hash::ContentHash;
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

/// Read buffer; chunks this big are hashed on all cores. Files are streamed, never
/// memory-mapped: a file truncated while mapped would crash the process (SIGBUS).
const CHUNK: usize = 16 * 1024 * 1024;
/// Bytes read from the start of a file for content sniffing.
const SNIFF_LEN: usize = 8192;

/// Result of hashing one file.
#[derive(Debug, Clone)]
pub(crate) struct Hashed {
    pub hash: ContentHash,
    /// Bytes actually hashed.
    pub size: u64,
    pub media_type: String,
}

/// Hash the file at `path` and sniff its media type (falling back to the extension).
/// Fails if the file changed while it was read (size or modification time differ
/// afterwards), so a half-written file is never recorded; the next scan retries.
pub(crate) fn hash_file(path: &Path) -> io::Result<Hashed> {
    // Never download an online-only file to hash it (review C13).
    let mut file = crate::cloud::open_local(path)?;
    let before = file.metadata()?;
    let mut head = vec![0u8; SNIFF_LEN];
    let head_len = read_up_to(&mut file, &mut head)?;
    head.truncate(head_len);

    let mut hasher = blake3::Hasher::new();
    hasher.update(&head);
    if before.len() >= CHUNK as u64 {
        let mut buffer = vec![0u8; CHUNK];
        loop {
            let n = read_up_to(&mut file, &mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update_rayon(&buffer[..n]);
        }
    } else {
        io::copy(&mut file, &mut hasher)?;
    }
    let size = hasher.count();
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
    Ok(Hashed {
        hash: hasher.finalize().into(),
        size,
        media_type: media_type(&head, ext),
    })
}

fn read_up_to(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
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
        _ => return None,
    };
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
