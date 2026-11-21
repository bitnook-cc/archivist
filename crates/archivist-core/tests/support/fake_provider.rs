//! A fake command tag provider for the integration tests (`tests/providers.rs`).
//!
//! `archivist-fake-provider <state dir> [mode]` reads a TagRequest from stdin, appends
//! it as one line to `<state dir>/requests.jsonl` and then, by mode:
//! - `tags` (default): prints `<state dir>/response.json`;
//! - `fail`: prints `boom` on stderr and exits with code 3;
//! - `sleep`: sleeps 30 seconds;
//! - `garbage`: prints something that is not JSON.

use std::{
    fs::OpenOptions,
    io::{Read, Write},
    path::PathBuf,
};

fn main() {
    let mut args = std::env::args().skip(1);
    let state = PathBuf::from(args.next().expect("state dir"));
    let mode = args.next().unwrap_or_else(|| "tags".into());
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).expect("stdin");
    let request: serde_json::Value = serde_json::from_str(&input).expect("request is JSON");
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(state.join("requests.jsonl"))
        .expect("request log");
    writeln!(log, "{request}").expect("log written");
    match mode.as_str() {
        "fail" => {
            eprintln!("boom");
            std::process::exit(3);
        }
        "sleep" => std::thread::sleep(std::time::Duration::from_secs(30)),
        "garbage" => println!("this is not json"),
        _ => {
            let response =
                std::fs::read_to_string(state.join("response.json")).expect("response.json");
            print!("{response}");
        }
    }
}
