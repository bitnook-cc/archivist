//! Platform-specific file facts: rename hints and cloud placeholders. Everything here
//! must compile on macOS, Windows and Linux.

use std::fs::Metadata;

/// Stable per-file identity used as a stat-cache and rename hint: `dev:inode` on Unix,
/// `volume serial:file index` on Windows (`GetFileInformationByHandle`).
#[cfg(unix)]
pub(crate) fn file_key(_path: &std::path::Path, metadata: &Metadata) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    Some(format!("{}:{}", metadata.dev(), metadata.ino()))
}

/// See the Unix version. Opens the file without read or write access (attributes
/// only), so a cloud placeholder is never hydrated; placeholders get no key.
#[cfg(windows)]
pub(crate) fn file_key(path: &std::path::Path, metadata: &Metadata) -> Option<String> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    if is_placeholder(metadata) {
        return None;
    }
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .share_mode(0x7) // read | write | delete
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let info = winapi_util::file::information(&file).ok()?;
    Some(format!(
        "{}:{}",
        info.volume_serial_number(),
        info.file_index()
    ))
}

/// No file key elsewhere.
#[cfg(not(any(unix, windows)))]
pub(crate) fn file_key(_path: &std::path::Path, _metadata: &Metadata) -> Option<String> {
    None
}

/// Whether two file keys name the same file. Only the inode part counts: the device
/// number of a volume changes when it is remounted, which must not force a rehash.
pub(crate) fn same_file_key(a: &str, b: &str) -> bool {
    let inode = |key: &str| key.rsplit(':').next().unwrap_or(key).to_owned();
    inode(a) == inode(b)
}

#[cfg(test)]
#[test]
fn file_keys_ignore_the_device() {
    assert!(same_file_key("16777220:123", "16777234:123"));
    assert!(!same_file_key("1:123", "1:124"));
}

/// Whether reading the file would trigger a cloud download (OneDrive / Files On-Demand
/// and other cloud-filter placeholders). Uses only the attributes from the directory
/// listing, so checking never hydrates the file.
#[cfg(windows)]
pub(crate) fn is_placeholder(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    metadata.file_attributes()
        & (FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
        != 0
}

/// macOS: dataless files (iCloud Drive "optimize storage", and Dropbox / OneDrive
/// through File Provider) carry `SF_DATALESS` in `st_flags`; reading one downloads it.
/// Older iCloud stubs (`.Name.ext.icloud`) are detected by name in the walker.
#[cfg(target_os = "macos")]
pub(crate) fn is_placeholder(metadata: &Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    const SF_DATALESS: u32 = 0x4000_0000;
    metadata.st_flags() & SF_DATALESS != 0
}

/// No placeholder detection on other systems.
#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn is_placeholder(_metadata: &Metadata) -> bool {
    false
}
