//! A fake command tag provider for the integration tests (`tests/providers.rs`).
//!
//! `archivist-fake-provider <state dir> [mode]` reads a TagRequest from stdin, appends
//! it as one line to `<state dir>/requests.jsonl` and then, by mode:
//! - `tags` (default): prints `<state dir>/response.json`, or `<state
//!   dir>/responses/<file name>.json` when that exists (one answer per file);
//! - `fail`: prints `boom` on stderr and exits with code 3;
//! - `sleep`: sleeps 30 seconds;
//! - `garbage`: prints something that is not JSON;
//! - `mutate`: records its working folder, environment and arguments in `<state
//!   dir>/env.json`, appends a line to `$ARCHIVIST_LIBRARY/tools/x.txt`, then prints
//!   `response.json`;
//! - `grandchild`: starts `<self> <state dir> heartbeat` (sharing stdout), then sleeps;
//! - `heartbeat` (no request read): writes a counter to `<state dir>/heartbeat` every
//!   50 ms for a minute.

use std::{
    fs::OpenOptions,
    io::{Read, Write},
    path::PathBuf,
};

fn main() {
    let mut args = std::env::args().skip(1);
    let state = PathBuf::from(args.next().expect("state dir"));
    let mode = args.next().unwrap_or_else(|| "tags".into());
    if mode == "heartbeat" {
        for n in 0..1200u32 {
            let _ = std::fs::write(state.join("heartbeat"), n.to_string());
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        return;
    }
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
        "grandchild" => {
            let mut grandchild =
                std::process::Command::new(std::env::current_exe().expect("own path"))
                    .arg(&state)
                    .arg("heartbeat")
                    .stdin(std::process::Stdio::null())
                    .spawn()
                    .expect("grandchild starts");
            std::thread::sleep(std::time::Duration::from_secs(30));
            let _ = grandchild.wait();
        }
        "mutate" => {
            let library = std::env::var("ARCHIVIST_LIBRARY").unwrap_or_default();
            let env = serde_json::json!({
                "cwd": std::env::current_dir().expect("cwd"),
                "library": library,
                "args": std::env::args().collect::<Vec<_>>(),
                "PYTHONSAFEPATH": std::env::var("PYTHONSAFEPATH").ok(),
                "PYTHONDONTWRITEBYTECODE": std::env::var("PYTHONDONTWRITEBYTECODE").ok(),
                "NODE_PATH": std::env::var("NODE_PATH").ok(),
            });
            std::fs::write(state.join("env.json"), env.to_string()).expect("env.json");
            let script = PathBuf::from(&library).join("tools").join("x.txt");
            let mut file = OpenOptions::new()
                .append(true)
                .open(script)
                .expect("script");
            writeln!(file, "changed").expect("script written");
            let response =
                std::fs::read_to_string(state.join("response.json")).expect("response.json");
            print!("{response}");
        }
        _ => {
            let name = request["name"].as_str().unwrap_or_default();
            let own = state.join("responses").join(format!("{name}.json"));
            let response = std::fs::read_to_string(own)
                .or_else(|_| std::fs::read_to_string(state.join("response.json")))
                .expect("response.json");
            print!("{response}");
        }
    }
}
