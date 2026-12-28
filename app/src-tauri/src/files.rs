//! Resolving library-relative paths from the webview to real files, safely.

use archivist_core::{folders, Roots};
use std::path::{Component, Path, PathBuf};

pub const REFUSED: &str = "That file isn't part of this library.";

/// Check the shape of a `/`-separated library-relative path from the webview: no
/// absolute paths, drive prefixes, `.`/`..`, empty segments, backslashes, and nothing
/// inside a `.archivist` folder (any segment, any case). It may start with the name of one
/// of the library's additional folders (`Movies 2:/…`, see `archivist_core::folders`).
pub fn check(rel: &str) -> Result<(), String> {
    let (folder, rel) = folders::split(rel);
    if !folder.is_empty() && rel.is_empty() {
        return Ok(());
    }
    if rel.is_empty() || rel.contains('\\') || rel.contains('\0') {
        return Err(REFUSED.into());
    }
    for part in rel.split('/') {
        let mut comps = Path::new(part).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(c)), None)
                if !c
                    .to_string_lossy()
                    .eq_ignore_ascii_case(archivist_core::META_DIR) => {}
            _ => return Err(REFUSED.into()),
        }
    }
    Ok(())
}

/// "Open" hands a file to its default app. A library may catalogue any type (the extension
/// list can be empty), so only documents, pictures, archives and media are opened that
/// way: never a program or script (S18).
pub const NOT_OPENED: &str =
    "Archivist only opens documents, pictures, archives and media files. Use “Show in folder” to find this one.";

const OPENABLE: &[&str] = &[
    // Books and documents
    "pdf", "epub", "mobi", "azw", "azw3", "kfx", "fb2", "djvu", "djv", "xps", "oxps", "txt", "md",
    "rtf", "doc", "docx", "odt", "pages", "xls", "xlsx", "ods", "numbers", "csv", "ppt", "pptx",
    "odp", "key", "chm", // Comics and archives
    "cbz", "cbr", "cb7", "cbt", "cba", "zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "xz",
    // Pictures
    "jpg", "jpeg", "png", "gif", "webp", "avif", "heic", "heif", "bmp", "tif", "tiff", "jxl", "psd",
    // Audio and video
    "mp3", "m4a", "m4b", "aac", "ogg", "oga", "opus", "flac", "wav", "mp4", "m4v", "mkv", "avi",
    "mov", "webm", "wmv", "mpg", "mpeg", "ts", "m2ts", "mts", "vob", "flv", "ogv", "divx", "3gp",
    // What belongs to a video
    "srt", "ass", "ssa", "vtt", "sub", "idx", "sup", "smi", "nfo", // 3D models
    "stl", "obj", "3mf",
];

/// Whether "Open" may hand `rel` to its default app.
pub fn openable(rel: &str) -> bool {
    Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| OPENABLE.iter().any(|k| k.eq_ignore_ascii_case(e)))
}

/// Resolve a library-relative path (as spelled on disk) against the library's folders:
/// [`check`]ed, and refused if it (through links) ends up outside its folder. The file must
/// exist.
pub fn resolve(roots: &Roots, rel: &str) -> Result<PathBuf, String> {
    check(rel)?;
    let root = roots.folder_of(rel).map_err(|_| {
        let name = folders::split(rel).0.trim_end_matches(':');
        format!("“{name}” isn't set up on this computer. Choose where it is in Library settings.")
    })?;
    if !root.is_dir() {
        return Err("The folder this file is in isn't connected.".into());
    }
    let path = roots.abs(rel).map_err(|_| REFUSED.to_owned())?;
    let real = path
        .canonicalize()
        .map_err(|_| "That file can't be found. It may have been moved or deleted.".to_owned())?;
    let real_root = root
        .canonicalize()
        .map_err(|e| format!("The library folder can't be reached ({e})."))?;
    if !real.starts_with(&real_root) {
        return Err(REFUSED.into());
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn every_file_type_of_the_presets_opens() {
        for preset in archivist_core::Preset::all() {
            for ext in &preset.extensions {
                assert!(openable(&format!("a.{ext}")), "{}: {ext}", preset.id);
            }
        }
        assert!(!openable("setup.exe"));
    }

    #[test]
    fn refuses_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        fs::create_dir_all(root.join("a/.archivist")).unwrap();
        fs::create_dir_all(root.join(".archivist")).unwrap();
        fs::write(root.join("a/x.pdf"), b"x").unwrap();
        fs::write(root.join(".archivist/lock"), b"").unwrap();
        fs::write(dir.path().join("outside.pdf"), b"x").unwrap();

        assert_eq!(
            resolve(&Roots::single(&root), "a/x.pdf").unwrap(),
            root.join("a").join("x.pdf")
        );
        for bad in [
            "",
            "../outside.pdf",
            "a/../../outside.pdf",
            "/etc/passwd",
            "C:/Windows/win.ini",
            "a\\x.pdf",
            ".archivist/lock",
            ".Archivist/lock",
            "a/.archivist/x",
            "a//x.pdf",
            "./a/x.pdf",
        ] {
            assert!(
                resolve(&Roots::single(&root), bad).is_err(),
                "{bad} should be refused"
            );
        }
        assert!(resolve(&Roots::single(&root), "a/missing.pdf").is_err());
    }

    #[test]
    fn opens_documents_never_programs() {
        for ok in [
            "a/x.pdf",
            "Comics/Saga v01.CBZ",
            "b/c.epub",
            "p.jpeg",
            "notes.txt",
        ] {
            assert!(openable(ok), "{ok}");
        }
        for bad in [
            "setup.exe",
            "run.bat",
            "x.cmd",
            "x.ps1",
            "x.sh",
            "x.app",
            "x.lnk",
            "x.js",
            "x.vbs",
            "x.msi",
            "x.jar",
            "x.scr",
            "x.html",
            "x.svg",
            "noext",
            "x.pdf.exe",
        ] {
            assert!(!openable(bad), "{bad}");
        }
    }
}
