//! Ctrl-C for command-line tools (review C28): the first Ctrl-C sets a cancel flag that
//! long operations poll (scan, analysis, covers, look-ups, Organize), so they stop
//! cleanly: committed work is kept, attempt markers are removed, a filing journal stays
//! resumable. A second Ctrl-C ends the process at once.
//!
//! The app has its own cancel buttons and does not use this.
#![allow(unsafe_code)]

use std::sync::{atomic::AtomicBool, Once};

static FLAG: AtomicBool = AtomicBool::new(false);

/// The process-wide cancel flag, set by Ctrl-C. The handler is installed on the first
/// call; pass the flag as the `cancel` argument of long operations.
pub fn cancel_on_ctrl_c() -> &'static AtomicBool {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(install);
    &FLAG
}

#[cfg(windows)]
fn install() {
    use windows_sys::{
        core::BOOL,
        Win32::System::Console::{SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_C_EVENT},
    };
    unsafe extern "system" fn handler(kind: u32) -> BOOL {
        if kind == CTRL_C_EVENT || kind == CTRL_BREAK_EVENT {
            if FLAG.swap(true, std::sync::atomic::Ordering::SeqCst) {
                // The handler runs on its own thread: exiting here is fine.
                std::process::exit(130);
            }
            eprintln!("Stopping… (press Ctrl-C again to quit at once)");
            return 1;
        }
        0
    }
    // SAFETY: `handler` is a valid `extern "system"` function for the whole process.
    if unsafe { SetConsoleCtrlHandler(Some(handler), 1) } == 0 {
        tracing::debug!("could not install the Ctrl-C handler");
    }
}

#[cfg(unix)]
fn install() {
    extern "C" fn handler(_signal: libc::c_int) {
        if FLAG.swap(true, std::sync::atomic::Ordering::SeqCst) {
            // SAFETY: `_exit` is async-signal-safe.
            unsafe { libc::_exit(130) };
        }
    }
    let handler: extern "C" fn(libc::c_int) = handler;
    // SAFETY: the handler only touches an atomic and calls `_exit`, both
    // async-signal-safe.
    unsafe {
        libc::signal(libc::SIGINT, handler as libc::sighandler_t);
    }
}

#[cfg(not(any(windows, unix)))]
fn install() {}
