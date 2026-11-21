fn main() {
    // Test binaries do not get the app's Windows manifest (tauri-build only links it into
    // bins), and without the Common Controls v6 dependency they fail to start with
    // STATUS_ENTRYPOINT_NOT_FOUND. Embed that dependency for the IPC tests.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-tests=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-tests=/MANIFESTDEPENDENCY:type='win32' \
             name='Microsoft.Windows.Common-Controls' version='6.0.0.0' \
             processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    }
    tauri_build::build()
}
