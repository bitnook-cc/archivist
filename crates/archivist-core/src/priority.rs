//! Background priority for work the user did not start and does not wait for (the
//! search index worker in the app, `docs/indexing.md` §5.2).
//!
//! [`lower_this_thread`] marks the calling thread as background work: on Windows the
//! thread enters background mode (lower CPU, disk and memory priority); everywhere, PDF
//! helper processes started from that thread run at a lower priority too (Windows:
//! below-normal priority class; Unix: `nice` 10). Other threads are unaffected, so a
//! cover or the reader started at the same time keeps normal priority.

use std::cell::Cell;

thread_local! {
    static LOW: Cell<bool> = const { Cell::new(false) };
}

/// Run the rest of this thread's work at background priority (see the module docs).
/// Best effort: a platform that refuses leaves the priority as it was.
pub fn lower_this_thread() {
    LOW.with(|l| l.set(true));
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
        };
        // SAFETY: the pseudo handle of the current thread is always valid.
        #[allow(unsafe_code)]
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
        }
    }
}

/// Whether [`lower_this_thread`] was called on this thread.
pub fn is_low() -> bool {
    LOW.with(Cell::get)
}

/// Extra process creation flags for a helper started from this thread (Windows).
#[cfg(windows)]
pub(crate) fn creation_flags() -> u32 {
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
    if is_low() {
        BELOW_NORMAL_PRIORITY_CLASS
    } else {
        0
    }
}

/// Lower a helper's priority before it runs, when started from a background thread
/// (Unix: `nice` 10; Windows uses [`creation_flags`]).
pub(crate) fn configure(_command: &mut std::process::Command) {
    #[cfg(unix)]
    if is_low() {
        use std::os::unix::process::CommandExt;
        // SAFETY: `nice` is async-signal-safe; it only changes the child's priority.
        #[allow(unsafe_code)]
        unsafe {
            _command.pre_exec(|| {
                libc::nice(10);
                Ok(())
            });
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_marked_thread_is_low() {
        std::thread::spawn(|| {
            assert!(!super::is_low());
            super::lower_this_thread();
            assert!(super::is_low());
        })
        .join()
        .unwrap();
        assert!(!super::is_low());
    }
}
