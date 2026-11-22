//! The archive helper for the integration tests: what the app and the CLI run when they
//! start themselves with `--archivist-unpack` (`archivist_core::unpack`). Tests point
//! the core at it with `unpack::set_helper(env!("CARGO_BIN_EXE_archivist-unpack"), …)`.

fn main() {
    std::process::exit(archivist_core::unpack::helper_main(
        std::env::args_os().skip(1),
    ));
}
