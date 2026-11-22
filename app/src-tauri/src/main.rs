// Prevents an extra console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Before anything else (the single-instance plugin included): started as the
    // archive helper, this process reads one RAR / 7z request and exits; otherwise it
    // becomes the helper for this app's archive reads.
    archivist_core::unpack::init();
    archivist_app_lib::run()
}
