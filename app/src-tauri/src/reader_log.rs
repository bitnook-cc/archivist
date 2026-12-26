//! What went wrong with pages of the in-app reader, kept on this computer to find out why
//! later: `logs/reader.log` in the local settings folder
//! ([`archivist_core::home::local_dir`]). The app has no console, so nothing else would
//! remember it. At most [`MAX_BYTES`] plus the file before it (`reader.old.log`).

use crate::state::lock;
use std::{
    fs,
    io::Write,
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

/// A log this long becomes `reader.old.log`, and a new one starts.
const MAX_BYTES: u64 = 1024 * 1024;

/// One line at a time (pages are served on threads of their own).
static WRITING: Mutex<()> = Mutex::new(());

/// Add `message` as one line, with the time (UTC). A log that can't be written is let go:
/// it must never get in the way of reading.
pub fn write(message: &str) {
    let Some(dir) = archivist_core::home::local_dir() else {
        return;
    };
    let _ = append(&dir.join("logs"), message, MAX_BYTES);
}

fn append(dir: &Path, message: &str, max: u64) -> std::io::Result<()> {
    let _one = lock(&WRITING);
    fs::create_dir_all(dir)?;
    let path = dir.join("reader.log");
    if fs::metadata(&path).is_ok_and(|m| m.len() >= max) {
        fs::rename(&path, dir.join("reader.old.log"))?;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let line = message.lines().map(str::trim).collect::<Vec<_>>().join(" ");
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{} {line}", archivist_core::journal::iso_utc(now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_keeps_one_line_each_and_stays_small() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        append(&logs, "page 0 failed:\n  why", 40).unwrap();
        append(&logs, "second", 40).unwrap();
        append(&logs, "third", 40).unwrap();
        let read = |name: &str| fs::read_to_string(logs.join(name)).unwrap();
        let old = read("reader.old.log");
        assert!(old.contains("Z page 0 failed: why\n"), "{old}");
        assert!(read("reader.log").ends_with("third\n"));
    }
}
