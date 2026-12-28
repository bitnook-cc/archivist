//! Moving files and folders to the system's Recycle Bin (Windows) or Trash (macOS).
//!
//! Never deletes: when the system would (a drive without a Recycle Bin, a bin switched
//! off, something too large for it), the file stays and the caller gets an error.

use std::{
    io,
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// Where tests' files go instead of the real Recycle Bin.
static DIVERTED: OnceLock<PathBuf> = OnceLock::new();

/// Send everything to `dir` instead, for the whole process. Not an API
/// ([`crate::home::isolate_for_tests`] calls it).
#[doc(hidden)]
pub fn divert_for_tests(dir: &Path) {
    let _ = DIVERTED.set(dir.to_owned());
}

/// Move each of `paths` (absolute; a folder goes as a whole) to the Recycle Bin. Windows
/// can take most of a second for each, so `next` is asked before every one: `Ok(false)`
/// stops, an error is that path's result. One result per path tried, in order; one that
/// failed is still where it was.
pub fn trash(paths: &[PathBuf], next: Next) -> Vec<io::Result<()>> {
    match DIVERTED.get() {
        _ if paths.is_empty() => Vec::new(),
        Some(dir) => each(paths, next, |path| divert(dir, path)),
        None => system::trash(paths, next),
    }
}

/// Asked with the index of the path that is next.
pub type Next<'a> = &'a mut (dyn FnMut(usize) -> io::Result<bool> + Send);

fn each(
    paths: &[PathBuf],
    next: Next,
    one: impl Fn(&Path) -> io::Result<()>,
) -> Vec<io::Result<()>> {
    let mut results = Vec::new();
    for (n, path) in paths.iter().enumerate() {
        match next(n) {
            Ok(false) => break,
            Ok(true) => results.push(one(path)),
            Err(e) => results.push(Err(e)),
        }
    }
    results
}

fn divert(dir: &Path, path: &Path) -> io::Result<()> {
    let own = dir.join(uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(&own)?;
    std::fs::rename(path, own.join(path.file_name().unwrap_or_default()))
}

fn refused() -> io::Error {
    io::Error::other("it can't go to the Recycle Bin from there, only be deleted for good")
}

#[cfg(windows)]
mod system {
    #![allow(unsafe_code)]

    use super::{each, refused, Next};
    use std::{
        cell::RefCell,
        ffi::OsStr,
        io,
        os::windows::ffi::OsStrExt,
        path::{Path, PathBuf},
        rc::Rc,
    };
    use windows::{
        core::{implement, Ref, Result, HRESULT, PCWSTR},
        Win32::{
            Foundation::E_ABORT,
            System::Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL,
                COINIT_APARTMENTTHREADED,
            },
            UI::Shell::{
                FileOperation, IFileOperation, IFileOperationProgressSink,
                IFileOperationProgressSink_Impl, IShellItem, SHCreateItemFromParsingName,
                FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO, FOF_NO_UI, TSF_DELETE_RECYCLE_IF_POSSIBLE,
            },
        },
    };

    pub fn trash(paths: &[PathBuf], next: Next) -> Vec<io::Result<()>> {
        // `IFileOperation` needs a single-threaded apartment: a thread of its own.
        std::thread::scope(|s| {
            s.spawn(|| {
                // SAFETY: a new thread; balanced below, after every COM object is gone.
                let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                let results = each(paths, next, one);
                if com.is_ok() {
                    // SAFETY: the call above succeeded on this thread.
                    unsafe { CoUninitialize() };
                }
                results
            })
            .join()
            .unwrap_or_else(|_| {
                let failed = || Err(io::Error::other("the Recycle Bin did not answer"));
                paths.iter().map(|_| failed()).collect()
            })
        })
    }

    /// What became of one path.
    #[derive(Default)]
    struct Seen {
        /// The system would have deleted it for good, and was stopped.
        refused: bool,
        failed: Option<HRESULT>,
        /// It now lies in the Recycle Bin.
        recycled: bool,
    }

    fn one(path: &Path) -> io::Result<()> {
        let seen = Rc::new(RefCell::new(Seen::default()));
        let done = delete(path, &seen);
        let seen = seen.borrow();
        if seen.recycled {
            return Ok(());
        }
        if seen.refused {
            return Err(refused());
        }
        if let Some(code) = seen.failed {
            return Err(io::Error::other(code.message()));
        }
        done.map_err(|e| io::Error::other(e.message()))?;
        Err(io::Error::other("the Recycle Bin didn't take it"))
    }

    fn delete(path: &Path, seen: &Rc<RefCell<Seen>>) -> Result<()> {
        let name: Vec<u16> = OsStr::new(&crate::cloud::shell_path(path))
            .encode_wide()
            .chain(Some(0))
            .collect();
        let sink: IFileOperationProgressSink = Sink(seen.clone()).into();
        // SAFETY: COM is initialized on this thread; `name` is NUL-terminated and
        // outlives the calls, and so does the sink.
        unsafe {
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            op.SetOperationFlags(FOF_NO_UI | FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE)?;
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None)?;
            op.DeleteItem(&item, &sink)?;
            op.PerformOperations()
        }
    }

    #[implement(IFileOperationProgressSink)]
    struct Sink(Rc<RefCell<Seen>>);

    #[allow(non_snake_case)]
    impl IFileOperationProgressSink_Impl for Sink_Impl {
        /// The one place that can stop a silent deletion for good: without this flag the
        /// item would not go to the Recycle Bin.
        fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> Result<()> {
            if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
                self.0.borrow_mut().refused = true;
                return Err(E_ABORT.into());
            }
            Ok(())
        }

        fn PostDeleteItem(
            &self,
            _: u32,
            _: Ref<IShellItem>,
            result: HRESULT,
            new: Ref<IShellItem>,
        ) -> Result<()> {
            let mut seen = self.0.borrow_mut();
            if result.is_err() {
                seen.failed = Some(result);
            } else if new.is_some() {
                seen.recycled = true;
            }
            Ok(())
        }

        fn StartOperations(&self) -> Result<()> {
            Ok(())
        }
        fn FinishOperations(&self, _: HRESULT) -> Result<()> {
            Ok(())
        }
        fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
            Ok(())
        }
        fn PostRenameItem(
            &self,
            _: u32,
            _: Ref<IShellItem>,
            _: &PCWSTR,
            _: HRESULT,
            _: Ref<IShellItem>,
        ) -> Result<()> {
            Ok(())
        }
        fn PreMoveItem(
            &self,
            _: u32,
            _: Ref<IShellItem>,
            _: Ref<IShellItem>,
            _: &PCWSTR,
        ) -> Result<()> {
            Ok(())
        }
        fn PostMoveItem(
            &self,
            _: u32,
            _: Ref<IShellItem>,
            _: Ref<IShellItem>,
            _: &PCWSTR,
            _: HRESULT,
            _: Ref<IShellItem>,
        ) -> Result<()> {
            Ok(())
        }
        fn PreCopyItem(
            &self,
            _: u32,
            _: Ref<IShellItem>,
            _: Ref<IShellItem>,
            _: &PCWSTR,
        ) -> Result<()> {
            Ok(())
        }
        fn PostCopyItem(
            &self,
            _: u32,
            _: Ref<IShellItem>,
            _: Ref<IShellItem>,
            _: &PCWSTR,
            _: HRESULT,
            _: Ref<IShellItem>,
        ) -> Result<()> {
            Ok(())
        }
        fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
            Ok(())
        }
        fn PostNewItem(
            &self,
            _: u32,
            _: Ref<IShellItem>,
            _: &PCWSTR,
            _: &PCWSTR,
            _: u32,
            _: HRESULT,
            _: Ref<IShellItem>,
        ) -> Result<()> {
            Ok(())
        }
        fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
            Ok(())
        }
        fn ResetTimer(&self) -> Result<()> {
            Ok(())
        }
        fn PauseTimer(&self) -> Result<()> {
            Ok(())
        }
        fn ResumeTimer(&self) -> Result<()> {
            Ok(())
        }
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::{each, Next};
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    use std::{
        io,
        path::{Path, PathBuf},
    };

    pub fn trash(paths: &[PathBuf], next: Next) -> Vec<io::Result<()>> {
        let manager = NSFileManager::defaultManager();
        let one = |path: &Path| {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            // Fails, and deletes nothing, on a volume without a Trash.
            manager
                .trashItemAtURL_resultingItemURL_error(&url, None)
                .map_err(|e| io::Error::other(e.localizedDescription().to_string()))
        };
        each(paths, next, one)
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod system {
    use super::{each, refused, Next};
    use std::{io, path::PathBuf};

    pub fn trash(paths: &[PathBuf], next: Next) -> Vec<io::Result<()>> {
        each(paths, next, |_| Err(refused()))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Uses the real Recycle Bin (and leaves small folders in it), so only on request:
    /// `ARCHIVIST_TRASH_TRIAL=<empty folder> cargo test -p archivist-core --lib real_bin -- --ignored`
    #[test]
    #[ignore = "uses the real Recycle Bin"]
    fn real_bin() {
        let base = PathBuf::from(std::env::var_os("ARCHIVIST_TRASH_TRIAL").unwrap());
        let count: usize = std::env::var("ARCHIVIST_TRASH_COUNT").map_or(1, |n| n.parse().unwrap());
        let paths: Vec<PathBuf> = (0..count)
            .map(|n| {
                let dir = base.join(format!("archivist-trial-{n}"));
                std::fs::create_dir_all(dir.join("sub")).unwrap();
                std::fs::write(dir.join("sub/note.txt"), b"trial").unwrap();
                dir
            })
            .collect();
        let start = std::time::Instant::now();
        let results = system::trash(&paths, &mut |_| Ok(true));
        println!("{count} in {:?}: {:?}", start.elapsed(), results.first());
        for (path, result) in paths.iter().zip(&results) {
            assert_eq!(path.exists(), result.is_err(), "{result:?}");
        }
        let gone = [base.join("not there")];
        assert!(system::trash(&gone, &mut |_| Ok(true))[0].is_err());
    }
}
