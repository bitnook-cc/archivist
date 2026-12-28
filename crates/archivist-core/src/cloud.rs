//! Cloud files: download online-only files and free up space (design §3, "Online-only
//! files").
//!
//! A library in Dropbox, OneDrive or iCloud Drive may hold online-only files. A scan
//! never reads them (§4.1, placeholder items). This module is what the app does when the
//! user asks for them explicitly:
//!
//! - **Download** asks the cloud app to keep the file on this computer and brings the
//!   content here. On Windows (Cloud Files API: OneDrive, Dropbox, iCloud for Windows) the
//!   file is *pinned* (`FILE_ATTRIBUTE_PINNED`, Explorer's "Always keep on this device")
//!   and then read once from start to end, which makes the cloud app download it and gives
//!   byte progress even when a client ignores the pin. On macOS, iCloud Drive files are
//!   asked for with `startDownloadingUbiquitousItemAtURL:` (the only way for an old
//!   `.Name.icloud` stub); other dataless files (Dropbox, OneDrive through File Provider)
//!   are read once, which materializes them.
//! - **Free up space** makes a downloaded file online-only again: on Windows it is
//!   *unpinned* (`FILE_ATTRIBUTE_UNPINNED`, Explorer's "Free up space", `attrib +U -P`),
//!   after which the cloud app removes the local copy. Dropbox ignores that mark, so it is
//!   asked through its own "Make online-only" command instead (`dropbox`). On macOS iCloud Drive files are
//!   evicted (`evictUbiquitousItemAtURL:`). File Provider clients (Dropbox, OneDrive on
//!   macOS) offer no way for other apps to do this: the app says to use "Remove Download"
//!   in Finder.
//!
//! The cloud app does the work in its own time, so [`download`] and [`free_up`] wait for
//! the files to change state, report progress through a sink and can be cancelled. The
//! calls into the system sit behind [`CloudBackend`], so tests use a fake ([`testing`]).
//! Nothing here touches the catalog: the app rescans afterwards, which turns downloaded
//! placeholders into normal items (`ScanReport::hydrated`) and freed files into
//! online-only ones that keep their item.

#[cfg(windows)]
mod dropbox;
#[cfg(windows)]
pub(crate) use dropbox::shell_path;

use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

/// What the user asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CloudAction {
    /// Bring online-only files to this computer and keep them here.
    Download,
    /// Make downloaded files online-only again.
    FreeUp,
}

/// Which kind of cloud client handles a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CloudProvider {
    /// Not in a cloud folder that Archivist knows how to manage.
    None,
    /// Windows Cloud Files API (OneDrive, Dropbox, iCloud for Windows, …).
    CloudFiles,
    /// iCloud Drive on macOS.
    Icloud,
    /// A macOS File Provider client (Dropbox, OneDrive, Google Drive): download only.
    FileProvider,
}

/// What can be done with one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudSupport {
    /// It can be brought to this computer (when it is online-only).
    pub download: bool,
    /// It can be made online-only (when it is on this computer).
    pub free_up: bool,
    pub provider: CloudProvider,
}

impl CloudSupport {
    pub const NONE: CloudSupport = CloudSupport {
        download: false,
        free_up: false,
        provider: CloudProvider::None,
    };
}

/// Where a file's content is right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LocalState {
    /// The content is on this computer.
    Local,
    /// Only a placeholder is here; reading it would download it.
    OnlineOnly,
    /// Neither the file nor a placeholder is there.
    Missing,
}

/// The system calls behind downloads and freeing up (a fake in tests).
pub trait CloudBackend: Send + Sync {
    /// What can be done with the file at `path` (absolute).
    fn support(&self, path: &Path) -> CloudSupport;
    /// Where its content is, without ever downloading it.
    fn state(&self, path: &Path) -> LocalState;
    /// Ask the cloud app to keep the file on this computer (pin it). A no-op where
    /// there is no such request; reading the file still brings it.
    fn keep(&self, path: &Path) -> io::Result<()>;
    /// Bring the content here, blocking until it is, reporting the bytes that arrived so
    /// far. Returns `Ok(false)` when `cancel` was set first.
    fn fetch(
        &self,
        path: &Path,
        progress: &mut dyn FnMut(u64),
        cancel: &AtomicBool,
    ) -> io::Result<bool> {
        read_through(self, path, progress, cancel)
    }
    /// Ask the cloud app to make the file online-only (unpin it, evict it).
    fn free_up(&self, path: &Path) -> io::Result<()>;
    /// [`free_up`](Self::free_up) for several files, one result per file in order. A
    /// cloud app that takes them all in one request gets one.
    fn free_up_all(&self, paths: &[&Path]) -> Vec<io::Result<()>> {
        paths.iter().map(|p| self.free_up(p)).collect()
    }
}

/// The iCloud stub that stands for `path` (`a/b.pdf` → `a/.b.pdf.icloud`), as the scan
/// recognizes them (`scan::walk`).
pub fn icloud_stub(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    Some(path.with_file_name(format!(".{name}.icloud")))
}

// ---- Reading only what is here (review C13) ------------------------------------------

/// The error inside the [`io::Error`] that [`open_local`] returns for a file whose
/// content is not on this computer: only a cloud placeholder (or an iCloud stub) is
/// here, and reading it would download it. Test for it with [`is_not_local`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotLocal {
    pub path: PathBuf,
}

impl std::fmt::Display for NotLocal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} is online-only (not on this computer); download it first",
            self.path.display()
        )
    }
}

impl std::error::Error for NotLocal {}

/// Whether `error` came from [`open_local`] or [`ensure_local`] refusing a file that is
/// not on this computer (as opposed to a missing or unreadable one).
pub fn is_not_local(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<NotLocal>())
}

/// `Ok` if the content of `path` is on this computer right now; an [`io::Error`]
/// wrapping [`NotLocal`] if only a placeholder is. Checks the file's placeholder state
/// (Windows attributes, macOS `SF_DATALESS`, an iCloud stub) without opening it, so it
/// never downloads anything. For readers that open the file themselves: call it right
/// before handing them the path.
pub fn ensure_local(path: &Path) -> io::Result<()> {
    match SystemCloud.state(path) {
        LocalState::OnlineOnly => Err(io::Error::other(NotLocal {
            path: path.to_owned(),
        })),
        LocalState::Local | LocalState::Missing => Ok(()),
    }
}

/// Open `path` for reading only if its content is still on this computer: the one
/// helper every background reader uses (scan hashing and therefore filing's verify,
/// extraction, covers, look-up excerpts). The catalog's `present` is only what the last
/// scan saw, and a cloud client may have evicted the file since; reading it then would
/// download it without the user asking (design §3, "Online-only files"). The state is
/// re-checked immediately before the open; a file that is not local fails with an
/// [`io::Error`] wrapping [`NotLocal`] ([`is_not_local`]), which callers treat as
/// "skip for now" (never as a permanent failure): the next scan records the file as
/// online-only.
pub fn open_local(path: &Path) -> io::Result<std::fs::File> {
    ensure_local(path)?;
    std::fs::File::open(path)
}

/// [`CloudBackend::fetch`] for files the system downloads when they are read: read the
/// file once, start to end, and throw the bytes away. When only an iCloud stub is there
/// (there is nothing to read), wait until the cloud app replaced it.
pub fn read_through<B: CloudBackend + ?Sized>(
    backend: &B,
    path: &Path,
    progress: &mut dyn FnMut(u64),
    cancel: &AtomicBool,
) -> io::Result<bool> {
    if !path.exists() {
        while backend.state(path) == LocalState::OnlineOnly {
            if cancel.load(Ordering::Acquire) {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        return match backend.state(path) {
            LocalState::Missing => Err(io::ErrorKind::NotFound.into()),
            _ => Ok(true),
        };
    }
    let mut file = std::fs::File::open(path)?;
    let mut buf = vec![0u8; 1 << 20];
    let mut read = 0u64;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Ok(false);
        }
        let n = match file.read(&mut buf) {
            Ok(0) => return Ok(true),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        read += n as u64;
        progress(read);
    }
}

// ---- Windows attribute flags (pure, so they are tested everywhere) ----------------

/// `FILE_ATTRIBUTE_PINNED`: "Always keep on this device".
pub const ATTR_PINNED: u32 = 0x0008_0000;
/// `FILE_ATTRIBUTE_UNPINNED`: "Free up space".
pub const ATTR_UNPINNED: u32 = 0x0010_0000;
/// `FILE_ATTRIBUTE_NORMAL`: what `SetFileAttributesW` needs when nothing else is set.
const ATTR_NORMAL: u32 = 0x80;
/// The attributes `SetFileAttributesW` accepts (read-only, hidden, system, archive,
/// temporary, offline, not content indexed, pinned, unpinned). Everything else the file
/// reports (directory, reparse point, sparse, recall flags) is not ours to pass back.
const ATTR_SETTABLE: u32 =
    0x1 | 0x2 | 0x4 | 0x20 | 0x100 | 0x1000 | 0x2000 | ATTR_PINNED | ATTR_UNPINNED;

/// The attributes to set to pin a file with attributes `current` (keeps the others).
pub fn pinned_attributes(current: u32) -> u32 {
    settable((current | ATTR_PINNED) & !ATTR_UNPINNED)
}

/// The attributes to set to unpin ("free up") a file with attributes `current`.
pub fn unpinned_attributes(current: u32) -> u32 {
    settable((current | ATTR_UNPINNED) & !ATTR_PINNED)
}

fn settable(attrs: u32) -> u32 {
    match attrs & ATTR_SETTABLE {
        0 => ATTR_NORMAL,
        a => a,
    }
}

// ---- Free disk space -----------------------------------------------------------------

/// Bytes free for this user on the drive that holds `path`.
#[cfg(windows)]
pub fn free_space(path: &Path) -> io::Result<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let dir = wide(path);
    let mut free = 0u64;
    // SAFETY: `dir` is a NUL-terminated UTF-16 string that outlives the call; the
    // out-pointers are valid or null.
    #[allow(unsafe_code)]
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            dir.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(free)
}

/// Bytes free for this user on the drive that holds `path`.
#[cfg(unix)]
pub fn free_space(path: &Path) -> io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: `c` is NUL-terminated and `stat` a valid out-pointer for the call.
    #[allow(unsafe_code)]
    let stat = unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut stat) != 0 {
            return Err(io::Error::last_os_error());
        }
        stat
    };
    #[allow(clippy::unnecessary_cast)]
    let free = stat.f_bavail as u64 * stat.f_frsize as u64;
    Ok(free)
}

/// Not known elsewhere.
#[cfg(not(any(windows, unix)))]
pub fn free_space(_path: &Path) -> io::Result<u64> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(windows)]
fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

// ---- The system backend ------------------------------------------------------------

/// The real thing: the Cloud Files API on Windows, Foundation on macOS.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCloud;

/// The state from the file system alone: a present file is local unless the platform
/// marks it as a placeholder; an absent one may be an iCloud stub.
fn fs_state(path: &Path, placeholder: impl FnOnce(&Path) -> Option<bool>) -> LocalState {
    match placeholder(path) {
        Some(true) => LocalState::OnlineOnly,
        Some(false) => LocalState::Local,
        None => match icloud_stub(path) {
            Some(stub) if stub.is_file() => LocalState::OnlineOnly,
            _ => LocalState::Missing,
        },
    }
}

#[cfg(windows)]
mod win {
    #![allow(unsafe_code)]
    use super::wide;
    use std::{io, path::Path};
    use windows_sys::Win32::Storage::{
        CloudFilters::{
            CfGetSyncRootInfoByPath, CF_SYNC_ROOT_BASIC_INFO, CF_SYNC_ROOT_INFO_BASIC,
            CF_SYNC_ROOT_INFO_STANDARD, CF_SYNC_ROOT_STANDARD_INFO,
        },
        FileSystem::{GetFileAttributesW, SetFileAttributesW, INVALID_FILE_ATTRIBUTES},
    };

    const OFFLINE: u32 = 0x0000_1000;
    const RECALL_ON_OPEN: u32 = 0x0004_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

    /// The file's attributes, without opening it (so nothing is downloaded).
    pub fn attributes(path: &Path) -> Option<u32> {
        let p = wide(path);
        // SAFETY: `p` is NUL-terminated and outlives the call.
        let attrs = unsafe { GetFileAttributesW(p.as_ptr()) };
        (attrs != INVALID_FILE_ATTRIBUTES).then_some(attrs)
    }

    pub fn is_placeholder(attrs: u32) -> bool {
        attrs & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
    }

    pub fn set_attributes(path: &Path, attrs: u32) -> io::Result<()> {
        let p = wide(path);
        // SAFETY: as above.
        if unsafe { SetFileAttributesW(p.as_ptr(), attrs) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Whether `path` lies in a Cloud Files sync root (OneDrive, Dropbox, …).
    pub fn in_sync_root(path: &Path) -> bool {
        let p = wide(path);
        let mut info = CF_SYNC_ROOT_BASIC_INFO { SyncRootFileId: 0 };
        let mut returned = 0u32;
        // SAFETY: `info` is a valid buffer of the size passed; `p` is NUL-terminated.
        let hr = unsafe {
            CfGetSyncRootInfoByPath(
                p.as_ptr(),
                CF_SYNC_ROOT_INFO_BASIC,
                (&mut info as *mut CF_SYNC_ROOT_BASIC_INFO).cast(),
                std::mem::size_of::<CF_SYNC_ROOT_BASIC_INFO>() as u32,
                &mut returned,
            )
        };
        hr >= 0
    }

    /// Whether `path` lies in Dropbox's sync root.
    pub fn in_dropbox(path: &Path) -> bool {
        let p = wide(path);
        // The identity Dropbox stores follows the fixed part, so leave room for it (at
        // most 64 KB); in `u64`s for the alignment.
        let mut buf = vec![0u64; (size_of::<CF_SYNC_ROOT_STANDARD_INFO>() + 0x1_0000) / 8];
        let mut returned = 0u32;
        // SAFETY: `buf` is a writable buffer of the size passed; `p` is NUL-terminated.
        let hr = unsafe {
            CfGetSyncRootInfoByPath(
                p.as_ptr(),
                CF_SYNC_ROOT_INFO_STANDARD,
                buf.as_mut_ptr().cast(),
                (buf.len() * 8) as u32,
                &mut returned,
            )
        };
        if hr < 0 {
            return false;
        }
        // SAFETY: the call filled the structure at the start of `buf`, which is large
        // enough and aligned for it; every bit pattern is valid for its integer fields.
        let info = unsafe { &*buf.as_ptr().cast::<CF_SYNC_ROOT_STANDARD_INFO>() };
        let name = &info.ProviderName;
        let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
        String::from_utf16_lossy(&name[..end]).eq_ignore_ascii_case("dropbox")
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    use std::{io, path::Path};

    fn url(path: &Path) -> io::Result<objc2::rc::Retained<NSURL>> {
        let s = path
            .to_str()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(NSURL::fileURLWithPath(&NSString::from_str(s)))
    }

    /// Whether iCloud Drive manages `path`.
    pub fn is_ubiquitous(path: &Path) -> bool {
        url(path).is_ok_and(|u| NSFileManager::defaultManager().isUbiquitousItemAtURL(&u))
    }

    pub fn start_download(path: &Path) -> io::Result<()> {
        let url = url(path)?;
        NSFileManager::defaultManager()
            .startDownloadingUbiquitousItemAtURL_error(&url)
            .map_err(|e| io::Error::other(format!("{e:?}")))
    }

    pub fn evict(path: &Path) -> io::Result<()> {
        let url = url(path)?;
        NSFileManager::defaultManager()
            .evictUbiquitousItemAtURL_error(&url)
            .map_err(|e| io::Error::other(format!("{e:?}")))
    }

    /// `SF_DATALESS`: the content is in the cloud (iCloud, File Provider).
    pub fn is_dataless(path: &Path) -> Option<bool> {
        use std::os::macos::fs::MetadataExt;
        const SF_DATALESS: u32 = 0x4000_0000;
        // `lstat` never materializes a dataless file.
        std::fs::symlink_metadata(path)
            .ok()
            .map(|m| m.st_flags() & SF_DATALESS != 0)
    }

    /// File Provider folders (Dropbox, OneDrive, Google Drive) live here.
    pub fn in_cloud_storage(path: &Path) -> bool {
        path.to_string_lossy().contains("/Library/CloudStorage/")
    }
}

impl CloudBackend for SystemCloud {
    #[cfg(windows)]
    fn support(&self, path: &Path) -> CloudSupport {
        if win::in_sync_root(path) {
            return CloudSupport {
                download: true,
                free_up: true,
                provider: CloudProvider::CloudFiles,
            };
        }
        CloudSupport {
            // Some other placeholder: reading it still brings it.
            download: self.state(path) == LocalState::OnlineOnly,
            ..CloudSupport::NONE
        }
    }

    #[cfg(target_os = "macos")]
    fn support(&self, path: &Path) -> CloudSupport {
        let stub = icloud_stub(path).is_some_and(|s| s.is_file());
        if stub || mac::is_ubiquitous(path) {
            return CloudSupport {
                download: true,
                free_up: true,
                provider: CloudProvider::Icloud,
            };
        }
        if mac::in_cloud_storage(path) || self.state(path) == LocalState::OnlineOnly {
            return CloudSupport {
                download: true,
                free_up: false,
                provider: CloudProvider::FileProvider,
            };
        }
        CloudSupport::NONE
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    fn support(&self, _path: &Path) -> CloudSupport {
        CloudSupport::NONE
    }

    fn state(&self, path: &Path) -> LocalState {
        #[cfg(windows)]
        let placeholder = |p: &Path| win::attributes(p).map(win::is_placeholder);
        #[cfg(target_os = "macos")]
        let placeholder = mac::is_dataless;
        #[cfg(not(any(windows, target_os = "macos")))]
        let placeholder = |p: &Path| p.is_file().then_some(false);
        fs_state(path, placeholder)
    }

    fn keep(&self, path: &Path) -> io::Result<()> {
        #[cfg(windows)]
        {
            if win::in_sync_root(path) {
                let attrs = win::attributes(path).ok_or_else(io::Error::last_os_error)?;
                return win::set_attributes(path, pinned_attributes(attrs));
            }
        }
        #[cfg(target_os = "macos")]
        {
            let stub = icloud_stub(path).is_some_and(|s| s.is_file());
            if stub || mac::is_ubiquitous(path) {
                return mac::start_download(path);
            }
        }
        let _ = path;
        Ok(())
    }

    fn free_up(&self, path: &Path) -> io::Result<()> {
        #[cfg(windows)]
        {
            if win::in_dropbox(path) {
                match dropbox::make_online_only(&[path]) {
                    Ok(()) => return Ok(()),
                    Err(e) => tracing::warn!("Dropbox didn't take {}: {e}", path.display()),
                }
            }
            if win::in_sync_root(path) {
                let attrs = win::attributes(path).ok_or_else(io::Error::last_os_error)?;
                return win::set_attributes(path, unpinned_attributes(attrs));
            }
        }
        #[cfg(target_os = "macos")]
        {
            if mac::is_ubiquitous(path) {
                return mac::evict(path);
            }
        }
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this folder's cloud app doesn't let other apps free up space",
        ))
    }

    #[cfg(windows)]
    fn free_up_all(&self, paths: &[&Path]) -> Vec<io::Result<()>> {
        let mut results = Vec::with_capacity(paths.len());
        for chunk in paths.chunks(FREE_UP_CHUNK) {
            if chunk.iter().all(|p| win::in_dropbox(p)) && dropbox::make_online_only(chunk).is_ok()
            {
                results.extend(chunk.iter().map(|_| Ok(())));
            } else {
                results.extend(chunk.iter().map(|p| self.free_up(p)));
            }
        }
        results
    }
}

/// How many files go into one request to Dropbox.
#[cfg(windows)]
const FREE_UP_CHUNK: usize = 100;

/// [`CloudBackend::support`] per folder: everything in one folder belongs to the same
/// cloud client, so a long list asks the system once per folder.
pub struct SupportCache<'a> {
    backend: &'a dyn CloudBackend,
    by_dir: HashMap<PathBuf, CloudSupport>,
}

impl<'a> SupportCache<'a> {
    pub fn new(backend: &'a dyn CloudBackend) -> Self {
        SupportCache {
            backend,
            by_dir: HashMap::new(),
        }
    }

    pub fn get(&mut self, path: &Path) -> CloudSupport {
        let Some(dir) = path.parent() else {
            return self.backend.support(path);
        };
        if let Some(s) = self.by_dir.get(dir) {
            // Download support may depend on the file's own state (a lone placeholder).
            if s.provider != CloudProvider::None {
                return *s;
            }
        }
        let s = self.backend.support(path);
        self.by_dir.insert(dir.to_owned(), s);
        s
    }
}

// ---- Running a request ---------------------------------------------------------------

/// One file of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudFile {
    /// The item it belongs to.
    pub item_uid: String,
    /// Catalog path (relative, `/`-separated).
    pub rel: String,
    /// Where it is on disk (absolute, the real file's name even for an iCloud stub).
    pub path: PathBuf,
    /// Its full size (placeholders report it too).
    pub size: u64,
}

/// Where a request stands; the sink sees it after every change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudProgress {
    pub files_total: u64,
    pub files_done: u64,
    pub bytes_total: u64,
    /// Bytes of the finished files plus what arrived of the current one.
    pub bytes_done: u64,
    /// Which files are finished (by index into the request).
    pub done: Vec<bool>,
    /// The file being downloaded and how many of its bytes arrived.
    pub current: Option<(usize, u64)>,
}

/// How a request ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudReport {
    /// Catalog paths that are now as asked (downloaded, or online-only).
    pub done: Vec<String>,
    /// Catalog paths the system refused, with the reason.
    pub failed: Vec<(String, String)>,
    /// Catalog paths asked for that the cloud app has not got to yet (still online-only
    /// after reading, or still local when the wait ran out). It may finish later.
    pub not_finished: Vec<String>,
    pub cancelled: bool,
}

/// Timing of [`download`] and [`free_up`].
#[derive(Debug, Clone, Copy)]
pub struct CloudOptions {
    /// How often a file's state is checked while waiting.
    pub poll: Duration,
    /// How long a read file may take to show as downloaded.
    pub settle: Duration,
    /// How long freeing up waits for the cloud app.
    pub free_up_wait: Duration,
}

impl Default for CloudOptions {
    fn default() -> Self {
        CloudOptions {
            poll: Duration::from_millis(500),
            settle: Duration::from_secs(10),
            free_up_wait: Duration::from_secs(120),
        }
    }
}

/// Total bytes of `files`.
pub fn total_bytes(files: &[CloudFile]) -> u64 {
    files.iter().map(|f| f.size).sum()
}

fn start(files: &[CloudFile]) -> CloudProgress {
    CloudProgress {
        files_total: files.len() as u64,
        bytes_total: total_bytes(files),
        done: vec![false; files.len()],
        ..CloudProgress::default()
    }
}

fn finish_one(p: &mut CloudProgress, i: usize, size: u64) {
    if !p.done[i] {
        p.done[i] = true;
        p.files_done += 1;
        p.bytes_done = p.bytes_done.saturating_add(size);
    }
    p.current = None;
}

fn describe(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::NotFound => "The file can't be found.".into(),
        io::ErrorKind::PermissionDenied => "Archivist isn't allowed to change this file.".into(),
        _ => e.to_string(),
    }
}

/// Bring `files` to this computer, one at a time: ask the cloud app to keep each one,
/// then read it through. Files already here count as done. When cancelled, the file
/// being downloaded is made online-only again (as it was); finished ones stay.
pub fn download(
    backend: &dyn CloudBackend,
    files: &[CloudFile],
    sink: &dyn Fn(&CloudProgress),
    cancel: &AtomicBool,
    options: CloudOptions,
) -> CloudReport {
    let mut report = CloudReport::default();
    let mut p = start(files);
    sink(&p);
    for (i, file) in files.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            report.cancelled = true;
            break;
        }
        match backend.state(&file.path) {
            LocalState::Local => {
                finish_one(&mut p, i, file.size);
                report.done.push(file.rel.clone());
                sink(&p);
                continue;
            }
            LocalState::Missing => {
                report
                    .failed
                    .push((file.rel.clone(), "The file can't be found.".into()));
                continue;
            }
            LocalState::OnlineOnly => {}
        }
        // A refused pin is not the end: reading the file brings it all the same.
        if let Err(e) = backend.keep(&file.path) {
            tracing::warn!("couldn't pin {}: {e}", file.path.display());
        }
        p.current = Some((i, 0));
        sink(&p);
        let base = p.bytes_done;
        let mut on_bytes = |n: u64| {
            let n = n.min(file.size);
            p.current = Some((i, n));
            p.bytes_done = base + n;
            sink(&p);
        };
        match backend.fetch(&file.path, &mut on_bytes, cancel) {
            Ok(true) => {
                p.bytes_done = base;
                if wait_for(
                    backend,
                    &file.path,
                    LocalState::Local,
                    options.settle,
                    options.poll,
                    cancel,
                ) {
                    report.done.push(file.rel.clone());
                } else {
                    report.not_finished.push(file.rel.clone());
                }
                finish_one(&mut p, i, file.size);
                sink(&p);
            }
            Ok(false) => {
                // Stopped halfway: give the cloud app its placeholder back.
                if backend.support(&file.path).free_up {
                    let _ = backend.free_up(&file.path);
                }
                report.cancelled = true;
                p.bytes_done = base;
                p.current = None;
                sink(&p);
                break;
            }
            Err(e) => {
                p.bytes_done = base;
                p.current = None;
                report.failed.push((file.rel.clone(), describe(&e)));
                sink(&p);
            }
        }
    }
    report
}

/// Whether `path` reached `state` within `wait` (checked every `poll`).
fn wait_for(
    backend: &dyn CloudBackend,
    path: &Path,
    state: LocalState,
    wait: Duration,
    poll: Duration,
    cancel: &AtomicBool,
) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        if backend.state(path) == state {
            return true;
        }
        if Instant::now() >= deadline || cancel.load(Ordering::Acquire) {
            return false;
        }
        std::thread::sleep(poll);
    }
}

/// Make `files` online-only: ask the cloud app for all of them, then wait (at most
/// `free_up_wait`) until it removed the local copies. Cancelling only stops the wait:
/// what was asked for is not taken back (the cloud app may still finish it).
pub fn free_up(
    backend: &dyn CloudBackend,
    files: &[CloudFile],
    sink: &dyn Fn(&CloudProgress),
    cancel: &AtomicBool,
    options: CloudOptions,
) -> CloudReport {
    let mut report = CloudReport::default();
    let mut p = start(files);
    sink(&p);
    let mut local = Vec::new();
    for (i, file) in files.iter().enumerate() {
        match backend.state(&file.path) {
            LocalState::OnlineOnly => {
                finish_one(&mut p, i, file.size);
                report.done.push(file.rel.clone());
            }
            LocalState::Missing => report
                .failed
                .push((file.rel.clone(), "The file can't be found.".into())),
            LocalState::Local => local.push(i),
        }
    }
    let paths: Vec<&Path> = local.iter().map(|&i| files[i].path.as_path()).collect();
    let mut waiting = Vec::new();
    for (i, asked) in local.into_iter().zip(backend.free_up_all(&paths)) {
        match asked {
            Ok(()) => waiting.push(i),
            Err(e) => report.failed.push((files[i].rel.clone(), describe(&e))),
        }
    }
    sink(&p);
    let deadline = Instant::now() + options.free_up_wait;
    while !waiting.is_empty() {
        let before = waiting.len();
        waiting.retain(|&i| {
            let file = &files[i];
            if backend.state(&file.path) == LocalState::Local {
                return true;
            }
            finish_one(&mut p, i, file.size);
            report.done.push(file.rel.clone());
            false
        });
        if waiting.len() != before {
            sink(&p);
        }
        if waiting.is_empty() {
            break;
        }
        if cancel.load(Ordering::Acquire) {
            report.cancelled = true;
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(options.poll);
    }
    report
        .not_finished
        .extend(waiting.iter().map(|&i| files[i].rel.clone()));
    report
}

/// A fake cloud client for tests (not an API): online-only files are iCloud stubs
/// (`.Name.pdf.icloud`, which the scan recognizes on every platform), downloading puts
/// the real file back and freeing up replaces it by a stub with the same size and
/// modification time.
#[doc(hidden)]
pub mod testing {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct FakeCloud {
        /// Content to deliver when a file is downloaded, by absolute path. Freeing up a
        /// file remembers its content here.
        pub contents: Mutex<HashMap<PathBuf, Vec<u8>>>,
        /// Bytes per progress step while "downloading".
        pub chunk: usize,
        /// Pause per step (to watch a download run).
        pub delay: Duration,
        /// While set, freeing up is accepted but nothing happens (a slow cloud app).
        pub stall_free_up: AtomicBool,
        /// While set, a download delivers nothing and waits until it is cancelled (a
        /// download that is still running whenever a test looks).
        pub hold_fetch: AtomicBool,
        /// Files that can't be freed up (not in a sync folder).
        pub local_only: Mutex<Vec<PathBuf>>,
        /// Every `keep` and `free_up` call, in order: (`"keep"` | `"free-up"`, path).
        pub calls: Mutex<Vec<(&'static str, PathBuf)>>,
    }

    impl FakeCloud {
        pub fn new() -> Self {
            FakeCloud {
                chunk: 4,
                ..FakeCloud::default()
            }
        }

        /// Make the file at `path` online-only now (as the cloud app would).
        pub fn dehydrate(&self, path: &Path) -> io::Result<()> {
            let meta = std::fs::metadata(path)?;
            let content = std::fs::read(path)?;
            let stub = icloud_stub(path).expect("file name");
            std::fs::write(&stub, vec![b'x'; content.len()])?;
            std::fs::OpenOptions::new()
                .write(true)
                .open(&stub)?
                .set_modified(meta.modified()?)?;
            std::fs::remove_file(path)?;
            self.contents
                .lock()
                .unwrap()
                .insert(path.to_owned(), content);
            Ok(())
        }
    }

    impl CloudBackend for FakeCloud {
        fn support(&self, path: &Path) -> CloudSupport {
            let local_only = self.local_only.lock().unwrap().iter().any(|p| p == path);
            CloudSupport {
                download: true,
                free_up: !local_only,
                provider: CloudProvider::CloudFiles,
            }
        }

        fn state(&self, path: &Path) -> LocalState {
            fs_state(path, |p| p.is_file().then_some(false))
        }

        fn keep(&self, path: &Path) -> io::Result<()> {
            self.calls.lock().unwrap().push(("keep", path.to_owned()));
            Ok(())
        }

        fn fetch(
            &self,
            path: &Path,
            progress: &mut dyn FnMut(u64),
            cancel: &AtomicBool,
        ) -> io::Result<bool> {
            let content = self
                .contents
                .lock()
                .unwrap()
                .get(path)
                .cloned()
                .ok_or(io::ErrorKind::NotFound)?;
            while self.hold_fetch.load(Ordering::Acquire) {
                if cancel.load(Ordering::Acquire) {
                    return Ok(false);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let mut sent = 0usize;
            while sent < content.len() {
                if cancel.load(Ordering::Acquire) {
                    return Ok(false);
                }
                std::thread::sleep(self.delay);
                sent = (sent + self.chunk.max(1)).min(content.len());
                progress(sent as u64);
            }
            std::fs::write(path, &content)?;
            if let Some(stub) = icloud_stub(path) {
                let _ = std::fs::remove_file(stub);
            }
            Ok(true)
        }

        fn free_up(&self, path: &Path) -> io::Result<()> {
            self.calls
                .lock()
                .unwrap()
                .push(("free-up", path.to_owned()));
            if !self.support(path).free_up {
                return Err(io::ErrorKind::Unsupported.into());
            }
            if self.stall_free_up.load(Ordering::Acquire) || !path.is_file() {
                return Ok(());
            }
            self.dehydrate(path)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{testing::FakeCloud, *};
    use std::sync::Mutex;

    #[test]
    fn pin_flags() {
        const READONLY: u32 = 0x1;
        const ARCHIVE: u32 = 0x20;
        const REPARSE: u32 = 0x400;
        const SPARSE: u32 = 0x200;
        const RECALL: u32 = 0x0040_0000;
        // A dehydrated OneDrive file: archive, sparse reparse point, recall on access, unpinned.
        let online = ARCHIVE | SPARSE | REPARSE | RECALL | ATTR_UNPINNED;
        assert_eq!(pinned_attributes(online), ARCHIVE | ATTR_PINNED);
        assert_eq!(unpinned_attributes(online), ARCHIVE | ATTR_UNPINNED);
        // A pinned read-only file: freeing it keeps read-only.
        let pinned = READONLY | ARCHIVE | REPARSE | ATTR_PINNED;
        assert_eq!(
            unpinned_attributes(pinned),
            READONLY | ARCHIVE | ATTR_UNPINNED
        );
        assert_eq!(pinned_attributes(pinned), READONLY | ARCHIVE | ATTR_PINNED);
        // Nothing settable left over: never 0, which SetFileAttributesW refuses.
        assert_eq!(settable(REPARSE | SPARSE), ATTR_NORMAL);
        assert_eq!(pinned_attributes(0) & ATTR_UNPINNED, 0);
        assert_eq!(unpinned_attributes(ATTR_PINNED) & ATTR_PINNED, 0);
    }

    #[test]
    fn stub_names() {
        assert_eq!(
            icloud_stub(Path::new("/a/Saga 01.cbz")),
            Some(PathBuf::from("/a/.Saga 01.cbz.icloud"))
        );
    }

    #[test]
    fn free_space_of_temp_dir() {
        let dir = tempfile::tempdir().unwrap();
        assert!(free_space(dir.path()).unwrap() > 0);
    }

    #[test]
    fn system_backend_on_plain_folders() {
        // A temp folder is not in a sync root: nothing to manage, files are local.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.pdf");
        std::fs::write(&file, b"%PDF").unwrap();
        let sys = SystemCloud;
        assert_eq!(sys.state(&file), LocalState::Local);
        assert_eq!(sys.state(&dir.path().join("gone.pdf")), LocalState::Missing);
        assert!(!sys.support(&file).free_up);
        assert!(sys.free_up(&file).is_err());
        assert!(file.is_file(), "nothing was removed");
    }

    fn files(dir: &Path, names: &[(&str, &[u8])]) -> (FakeCloud, Vec<CloudFile>) {
        let fake = FakeCloud::new();
        let mut out = Vec::new();
        for (i, (name, content)) in names.iter().enumerate() {
            let path = dir.join(name);
            std::fs::write(&path, content).unwrap();
            out.push(CloudFile {
                item_uid: format!("u{i}"),
                rel: (*name).to_owned(),
                path,
                size: content.len() as u64,
            });
        }
        (fake, out)
    }

    fn quick() -> CloudOptions {
        CloudOptions {
            poll: Duration::from_millis(5),
            settle: Duration::from_millis(50),
            free_up_wait: Duration::from_millis(200),
        }
    }

    #[test]
    fn download_reports_progress_and_totals() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, list) = files(
            dir.path(),
            &[("a.pdf", b"0123456789"), ("b.pdf", b"abcdef")],
        );
        assert_eq!(total_bytes(&list), 16);
        for f in &list {
            fake.dehydrate(&f.path).unwrap();
            assert_eq!(fake.state(&f.path), LocalState::OnlineOnly);
        }
        let seen = Mutex::new(Vec::new());
        let sink = |p: &CloudProgress| seen.lock().unwrap().push((p.files_done, p.bytes_done));
        let report = download(&fake, &list, &sink, &AtomicBool::new(false), quick());
        assert_eq!(report.done, ["a.pdf", "b.pdf"]);
        assert!(report.failed.is_empty() && report.not_finished.is_empty());
        assert_eq!(std::fs::read(&list[0].path).unwrap(), b"0123456789");
        let seen = seen.into_inner().unwrap();
        assert_eq!(seen.last(), Some(&(2, 16)));
        // Bytes grow while a file arrives (4 at a time), and never go back.
        assert!(seen.contains(&(0, 4)) && seen.contains(&(1, 14)));
        assert!(seen.windows(2).all(|w| w[0].1 <= w[1].1));
        let calls = fake.calls.lock().unwrap();
        assert_eq!(calls.iter().filter(|c| c.0 == "keep").count(), 2);
    }

    /// C13: the shared helper opens local files and refuses placeholders.
    #[test]
    fn c13_open_local_refuses_online_only_files() {
        let dir = tempfile::tempdir().unwrap();
        let here = dir.path().join("here.pdf");
        std::fs::write(&here, b"content").unwrap();
        assert!(open_local(&here).is_ok());
        // An iCloud stub stands for an online-only file on every platform.
        let away = dir.path().join("away.pdf");
        std::fs::write(icloud_stub(&away).unwrap(), b"x").unwrap();
        let err = open_local(&away).unwrap_err();
        assert!(is_not_local(&err), "{err}");
        assert!(err.to_string().contains("online-only"));
        // A plain missing file is an ordinary error.
        let gone = open_local(&dir.path().join("gone.pdf")).unwrap_err();
        assert!(!is_not_local(&gone));
        assert_eq!(gone.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn download_skips_local_and_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, mut list) = files(dir.path(), &[("here.pdf", b"here")]);
        list.push(CloudFile {
            item_uid: "x".into(),
            rel: "gone.pdf".into(),
            path: dir.path().join("gone.pdf"),
            size: 3,
        });
        let report = download(&fake, &list, &|_| {}, &AtomicBool::new(false), quick());
        assert_eq!(report.done, ["here.pdf"]);
        assert_eq!(report.failed.len(), 1);
        assert!(fake.calls.lock().unwrap().is_empty(), "nothing to ask for");
    }

    #[test]
    fn cancelled_download_puts_the_placeholder_back() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, list) = files(dir.path(), &[("a.pdf", b"0123456789"), ("b.pdf", b"ab")]);
        for f in &list {
            fake.dehydrate(&f.path).unwrap();
        }
        let cancel = AtomicBool::new(false);
        // Stop as soon as the first bytes arrive.
        let sink = |p: &CloudProgress| {
            if p.bytes_done > 0 {
                cancel.store(true, Ordering::Release);
            }
        };
        let report = download(&fake, &list, &sink, &cancel, quick());
        assert!(report.cancelled);
        assert!(report.done.is_empty());
        assert_eq!(fake.state(&list[0].path), LocalState::OnlineOnly);
        assert_eq!(fake.state(&list[1].path), LocalState::OnlineOnly);
        let calls = fake.calls.lock().unwrap();
        assert_eq!(
            calls.as_slice(),
            [
                ("keep", list[0].path.clone()),
                ("free-up", list[0].path.clone())
            ]
        );
    }

    #[test]
    fn free_up_waits_for_the_cloud_app() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, list) = files(
            dir.path(),
            &[
                ("a.pdf", b"0123456789"),
                ("b.pdf", b"abcdef"),
                ("c.pdf", b"c"),
            ],
        );
        fake.local_only.lock().unwrap().push(list[2].path.clone());
        let mtime = std::fs::metadata(&list[0].path)
            .unwrap()
            .modified()
            .unwrap();
        let last = Mutex::new(CloudProgress::default());
        let report = free_up(
            &fake,
            &list,
            &|p| *last.lock().unwrap() = p.clone(),
            &AtomicBool::new(false),
            quick(),
        );
        assert_eq!(report.done, ["a.pdf", "b.pdf"]);
        assert_eq!(report.failed.len(), 1, "c.pdf is not in a sync folder");
        let last = last.into_inner().unwrap();
        assert_eq!(
            (last.files_done, last.bytes_done, last.bytes_total),
            (2, 16, 17)
        );
        // The stub keeps size and time, so the scan keeps the file's item.
        let stub = icloud_stub(&list[0].path).unwrap();
        let meta = std::fs::metadata(stub).unwrap();
        assert_eq!((meta.len(), meta.modified().unwrap()), (10, mtime));
        assert_eq!(fake.state(&list[2].path), LocalState::Local);
    }

    /// Against a real cloud app: `ARCHIVIST_FREE_UP` names downloaded files (separated by
    /// `|`) in its folder, which become online-only.
    /// `cargo test -p archivist-core --lib real_cloud_app -- --ignored --nocapture`
    #[test]
    #[ignore = "makes real files online-only"]
    fn free_up_with_the_real_cloud_app() {
        let list: Vec<CloudFile> = std::env::var("ARCHIVIST_FREE_UP")
            .unwrap()
            .split('|')
            .map(|p| CloudFile {
                item_uid: p.into(),
                rel: p.into(),
                path: p.into(),
                size: 1,
            })
            .collect();
        let start = Instant::now();
        let cancel = AtomicBool::new(false);
        let options = CloudOptions {
            free_up_wait: Duration::from_secs(40),
            ..CloudOptions::default()
        };
        let report = free_up(&SystemCloud, &list, &|_| {}, &cancel, options);
        println!("{:?} {report:?}", start.elapsed());
        assert_eq!(report.done.len(), list.len());
    }

    #[test]
    fn free_up_gives_up_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let (fake, list) = files(dir.path(), &[("a.pdf", b"0123")]);
        fake.stall_free_up.store(true, Ordering::Release);
        let report = free_up(&fake, &list, &|_| {}, &AtomicBool::new(false), quick());
        assert!(report.done.is_empty());
        assert_eq!(report.not_finished, ["a.pdf"]);
        assert!(!report.cancelled);
    }

    #[test]
    fn support_is_cached_per_folder() {
        struct Counting(Mutex<u32>);
        impl CloudBackend for Counting {
            fn support(&self, _: &Path) -> CloudSupport {
                *self.0.lock().unwrap() += 1;
                CloudSupport {
                    download: true,
                    free_up: true,
                    provider: CloudProvider::Icloud,
                }
            }
            fn state(&self, _: &Path) -> LocalState {
                LocalState::Local
            }
            fn keep(&self, _: &Path) -> io::Result<()> {
                Ok(())
            }
            fn free_up(&self, _: &Path) -> io::Result<()> {
                Ok(())
            }
        }
        let backend = Counting(Mutex::new(0));
        let mut cache = SupportCache::new(&backend);
        for name in ["a", "b", "c"] {
            assert!(cache.get(&Path::new("/lib/x").join(name)).free_up);
        }
        cache.get(Path::new("/lib/y/d"));
        assert_eq!(*backend.0.lock().unwrap(), 2);
    }
}
