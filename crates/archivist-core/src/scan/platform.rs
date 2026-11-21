//! Platform-specific file facts: rename hints and cloud placeholders. Everything here
//! must compile on macOS, Windows and Linux.

use std::fs::Metadata;

/// Stable per-file identity used as a stat-cache hint: `dev:inode` on Unix.
///
/// TODO: on Windows the volume serial + file index needs `GetFileInformationByHandle`
/// (`MetadataExt::file_index` is unstable), so it is `None` there for now.
#[cfg(unix)]
pub(crate) fn file_key(metadata: &Metadata) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    Some(format!("{}:{}", metadata.dev(), metadata.ino()))
}

/// See the Unix version.
#[cfg(not(unix))]
pub(crate) fn file_key(_metadata: &Metadata) -> Option<String> {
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

/// macOS iCloud stubs (`.Name.ext.icloud`) are detected by name in the walker.
///
/// TODO: newer macOS File Provider placeholders (iCloud Drive "optimize storage" on
/// APFS, Dropbox/OneDrive on macOS) are dataless files flagged with `SF_DATALESS` in
/// `st_flags`; reading them triggers a download. Detecting that needs `libc`.
#[cfg(not(windows))]
pub(crate) fn is_placeholder(_metadata: &Metadata) -> bool {
    false
}
