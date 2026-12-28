//! Dropbox's own "Make online-only", the command it adds to Explorer's menu.
//!
//! Dropbox takes the system's "Free up space" mark (`FILE_ATTRIBUTE_UNPINNED`) off a
//! file again within a second or two and leaves the content where it is, and
//! `CfDehydratePlaceholder` waits for an answer it never gives (both seen with Dropbox
//! 283 on Windows 11). Its menu command does work, at once and for many files together.
//! The command is a COM class (`IExplorerCommand`) that Dropbox registers for its sync
//! folder; its class id doubles as the menu verb, so it does not depend on the language.
#![allow(unsafe_code)]

use std::{
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use windows::{
    core::{Error, Result, GUID, PCWSTR},
    Win32::{
        Foundation::E_ACCESSDENIED,
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
        },
        UI::Shell::{
            Common::ITEMIDLIST, IExplorerCommand, ILFree, SHCreateShellItemArrayFromIDLists,
            SHParseDisplayName, ECS_ENABLED,
        },
    },
};

/// "Make online-only" (`MenuVerbHandler_…` of Dropbox's `SyncRootManager` entry).
const MAKE_ONLINE_ONLY: GUID = GUID::from_u128(0x0430E2DE_632B_4AD1_8F62_A53D61AE9C63);

/// COM for this thread while alive.
struct Com(bool);

impl Com {
    fn new() -> Com {
        // SAFETY: balanced by `CoUninitialize` below when it succeeded. A thread that
        // already chose the other threading model keeps it, which is fine here.
        Com(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: this thread's `CoInitializeEx` succeeded.
            unsafe { CoUninitialize() }
        }
    }
}

/// A shell item id list, freed when dropped.
struct Pidl(*mut ITEMIDLIST);

impl Pidl {
    fn new(path: &Path) -> Result<Pidl> {
        let name: Vec<u16> = OsStr::new(&shell_path(path))
            .encode_wide()
            .chain(Some(0))
            .collect();
        let mut pidl = std::ptr::null_mut();
        // SAFETY: `name` is NUL-terminated and outlives the call; `pidl` is a valid
        // out-pointer whose result this type owns.
        unsafe { SHParseDisplayName(PCWSTR(name.as_ptr()), None, &mut pidl, 0, None) }?;
        Ok(Pidl(pidl))
    }
}

impl Drop for Pidl {
    fn drop(&mut self) {
        // SAFETY: allocated by `SHParseDisplayName`, freed once.
        unsafe { ILFree(Some(self.0)) }
    }
}

/// `path` as the shell takes it: backslashes only, no `\\?\` in front.
pub(crate) fn shell_path(path: &Path) -> PathBuf {
    let s = path.to_string_lossy().replace('/', "\\");
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{unc}").into();
    }
    s.strip_prefix(r"\\?\").unwrap_or(&s).into()
}

/// Ask Dropbox to make `paths` online-only, all at once. An error means that it was not
/// asked (it isn't running, or the command doesn't apply to every one of them).
pub fn make_online_only(paths: &[&Path]) -> Result<()> {
    let _com = Com::new();
    let pidls = paths
        .iter()
        .map(|p| Pidl::new(p))
        .collect::<Result<Vec<_>>>()?;
    let ids: Vec<*const ITEMIDLIST> = pidls.iter().map(|p| p.0.cast_const()).collect();
    // SAFETY: COM is initialized on this thread; the id lists live until the end.
    unsafe {
        let command: IExplorerCommand = CoCreateInstance(&MAKE_ONLINE_ONLY, None, CLSCTX_ALL)?;
        let items = SHCreateShellItemArrayFromIDLists(&ids)?;
        // Hidden or greyed out for a file it can't free (and for one that already is).
        if command.GetState(&items, true)? != ECS_ENABLED.0 as u32 {
            return Err(Error::from_hresult(E_ACCESSDENIED));
        }
        command.Invoke(&items, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_paths() {
        let shell = |p: &str| shell_path(Path::new(p)).to_string_lossy().into_owned();
        assert_eq!(
            shell(r"C:\Comics\DC/Saga/a.cbz"),
            r"C:\Comics\DC\Saga\a.cbz"
        );
        assert_eq!(shell(r"\\?\C:\Comics\a.cbz"), r"C:\Comics\a.cbz");
        assert_eq!(shell(r"\\?\UNC\nas\c\a.cbz"), r"\\nas\c\a.cbz");
    }

    #[test]
    fn refuses_a_file_outside_dropbox() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.pdf");
        std::fs::write(&file, b"%PDF").unwrap();
        assert!(make_online_only(&[&file]).is_err());
        assert!(make_online_only(&[&dir.path().join("gone.pdf")]).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"%PDF");
    }
}
