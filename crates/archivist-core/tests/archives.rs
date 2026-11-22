//! RAR and 7z go through the archive helper process (`archivist_core::unpack`): hostile
//! headers end the helper, never this process (review X1, X4).

use archivist_core::{unpack, ContentHash, NoProgress, ThumbSize, ThumbSource, Thumbs};
use std::path::{Path, PathBuf};

fn use_helper() {
    unpack::set_helper(env!("CARGO_BIN_EXE_archivist-unpack"), Vec::new());
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(bytes);
    crc.sum()
}

/// A 7z of 43 bytes whose header claims 2^40 files: the 7z reader allocates
/// `vec![entry; 2^40]` before anything checks the count, and the failed allocation
/// aborts the process that runs it.
fn sevenz_bomb() -> Vec<u8> {
    let mut header = vec![0x01, 0x05, 0xFF]; // kHeader, kFilesInfo, 8-byte number:
    header.extend((1u64 << 40).to_le_bytes());
    let mut start = Vec::new();
    start.extend(0u64.to_le_bytes()); // next header offset
    start.extend((header.len() as u64).to_le_bytes());
    start.extend(crc32(&header).to_le_bytes());
    let mut out = b"7z\xbc\xaf\x27\x1c\x00\x04".to_vec();
    out.extend(crc32(&start).to_le_bytes());
    out.extend(start);
    out.extend(header);
    out
}

fn thumbs_source(path: &Path, media_type: &str) -> ThumbSource {
    ThumbSource {
        hash: ContentHash::from(blake3::hash(&std::fs::read(path).unwrap())),
        media_type: media_type.into(),
        size: std::fs::metadata(path).unwrap().len(),
        path: path.to_owned(),
    }
}

#[test]
fn a_tiny_hostile_cb7_stops_only_the_helper() {
    use_helper();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bomb.cb7");
    std::fs::write(&path, sevenz_bomb()).unwrap();
    assert!(std::fs::metadata(&path).unwrap().len() < 64);

    // The file really is hostile: the process that parses it dies (it used to be the
    // app's own process).
    let mut helper = std::process::Command::new(env!("CARGO_BIN_EXE_archivist-unpack"))
        .arg(&path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        let mut stdin = helper.stdin.take().unwrap();
        stdin
            .write_all(b"{\"op\":\"list\",\"container\":\"7z\"}\n")
            .unwrap();
    }
    let out = helper.wait_with_output().unwrap();
    assert!(
        !out.status.success() && out.stdout.is_empty(),
        "{:?} {}",
        out.status,
        String::from_utf8_lossy(&out.stdout)
    );

    // Reader: the open fails, this process carries on.
    let Err(err) = archivist_core::reader::ComicBook::open(&path) else {
        panic!("the open fails");
    };
    assert!(err.to_string().contains("archive"), "{err}");

    // Covers: "no cover", cached.
    let meta = dir.path().join("meta");
    let thumbs = Thumbs::new(&meta);
    let source = thumbs_source(&path, "application/x-cb7");
    assert_eq!(
        thumbs.get_or_generate(&source, ThumbSize::Small).unwrap(),
        None
    );
    let report = thumbs.generate_all(&[source], &NoProgress, &Default::default());
    assert_eq!(report.cached, 1);
}

#[test]
fn rar_and_7z_read_through_the_helper() {
    use_helper();
    let dir = tempfile::tempdir().unwrap();
    for (name, media_type) in [
        ("rar4.cbr", "application/vnd.comicbook-rar"),
        ("rar5-solid.cbr", "application/vnd.comicbook-rar"),
        ("comic.cb7", "application/x-cb7"),
    ] {
        let path = fixture(name);
        let book = archivist_core::reader::ComicBook::open(&path).unwrap();
        assert_eq!(book.page_count(), 2, "{name}");
        let page = book.page(0).unwrap();
        assert!(!page.0.is_empty(), "{name}");
        let thumbs = Thumbs::new(&dir.path().join(name));
        let source = thumbs_source(&path, media_type);
        assert!(
            thumbs
                .get_or_generate(&source, ThumbSize::Small)
                .unwrap()
                .is_some(),
            "{name}"
        );
    }
}
