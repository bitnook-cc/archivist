//! Resolving library-relative paths from the webview to real files, safely.

use std::path::{Component, Path, PathBuf};

pub const REFUSED: &str = "That file isn't part of this library.";

/// Check the shape of a `/`-separated library-relative path from the webview: no
/// absolute paths, drive prefixes, `.`/`..`, empty segments, backslashes, and nothing
/// inside a `.archivist` folder (any segment, any case).
pub fn check(rel: &str) -> Result<(), String> {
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

/// Resolve a library-relative path (as spelled on disk) against `root`: [`check`]ed,
/// and refused if it (through links) ends up outside the library. The file must exist.
pub fn resolve(root: &Path, rel: &str) -> Result<PathBuf, String> {
    check(rel)?;
    let mut path = root.to_owned();
    for part in rel.split('/') {
        path.push(part);
    }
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
    fn refuses_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        fs::create_dir_all(root.join("a/.archivist")).unwrap();
        fs::create_dir_all(root.join(".archivist")).unwrap();
        fs::write(root.join("a/x.pdf"), b"x").unwrap();
        fs::write(root.join(".archivist/lock"), b"").unwrap();
        fs::write(dir.path().join("outside.pdf"), b"x").unwrap();

        assert_eq!(
            resolve(&root, "a/x.pdf").unwrap(),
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
            assert!(resolve(&root, bad).is_err(), "{bad} should be refused");
        }
        assert!(resolve(&root, "a/missing.pdf").is_err());
    }
}
