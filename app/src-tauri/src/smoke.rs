//! Debug builds only: `ARCHIVIST_READER_SMOKE=<folder>` opens (or creates) the library in
//! that folder at start-up, opens every readable item in the reader and lets the webview
//! itself fetch a few pages through the `archivist-page` scheme (as `<img>` and `fetch`,
//! so the scheme, its headers and the CSP are what the reader really gets). The results
//! are printed to the terminal as `[reader smoke] …` lines. Never part of a release.

use crate::state::{AppState, OpenLibrary};
use archivist_core::{ItemFilter, Library, NoProgress};
use std::{path::PathBuf, sync::atomic::AtomicBool, time::Duration};
use tauri::{AppHandle, Manager, Runtime};

pub const ENV: &str = "ARCHIVIST_READER_SMOKE";

/// Print a line from the webview's part of the smoke run.
#[tauri::command]
pub fn dev_log(line: String) -> Result<(), String> {
    if !cfg!(debug_assertions) {
        return Err("Not available.".into());
    }
    for part in line.split(" | ") {
        eprintln!("[reader smoke] webview: {part}");
    }
    Ok(())
}

pub fn start<R: Runtime>(app: &AppHandle<R>) {
    if !cfg!(debug_assertions) {
        return;
    }
    let Some(root) = std::env::var_os(ENV).map(PathBuf::from) else {
        return;
    };
    let app = app.clone();
    std::thread::spawn(move || {
        if let Err(e) = run(&app, root) {
            eprintln!("[reader smoke] failed: {e}");
        }
    });
}

fn run<R: Runtime>(app: &AppHandle<R>, root: PathBuf) -> Result<(), String> {
    // Let the window load first.
    std::thread::sleep(Duration::from_secs(4));
    let mut library = if Library::find(&root).is_some() {
        Library::open(&root).map_err(|e| e.to_string())?
    } else {
        Library::create(&root, "Reader smoke", "comics").map_err(|e| e.to_string())?
    };
    let cancel = AtomicBool::new(false);
    library
        .scan(&NoProgress, &cancel)
        .map_err(|e| e.to_string())?;
    library
        .analyze(&|_: archivist_core::AnalysisProgress| {}, &cancel)
        .map_err(|e| e.to_string())?;
    let state = app.state::<AppState>();
    state.install(OpenLibrary::new(library)?);
    let items =
        state.with(|open| crate::items::collect_all(&open.read(), &ItemFilter::default()))?;
    eprintln!("[reader smoke] {} items", items.len());
    let mut checks = Vec::new();
    for item in items {
        match crate::reader::open(&state, &item.uid) {
            Ok(book) => {
                eprintln!(
                    "[reader smoke] opened {:?}: {} with {} pages, reading {}",
                    item.title, book.kind, book.pages, book.reading
                );
                let base = |page: &str| {
                    let encoded = format!("{}%2F{page}", book.token);
                    if cfg!(windows) {
                        format!("http://archivist-page.localhost/{encoded}")
                    } else {
                        format!("archivist-page://localhost/{encoded}")
                    }
                };
                match book.kind.as_str() {
                    "epub" => {
                        checks.push((format!("{} files", item.title), base("entries"), "fetch"));
                        checks.push((
                            format!("{} container", item.title),
                            format!("{}?n=META-INF%2Fcontainer.xml", base("entry")),
                            "fetch",
                        ));
                    }
                    "pdf" => {
                        for p in 0..book.pages.min(2) {
                            checks.push((
                                format!("{} p{p}", item.title),
                                format!("{}?w=900", base(&p.to_string())),
                                "img",
                            ));
                        }
                        checks.push((format!("{} p99", item.title), base("99"), "fetch"));
                    }
                    _ => {
                        for p in 0..book.pages.min(2) {
                            checks.push((
                                format!("{} p{p}", item.title),
                                base(&p.to_string()),
                                "img",
                            ));
                        }
                    }
                }
                let saved = crate::reader::progress(
                    &state,
                    &book.token,
                    archivist_core::catalog::ReadingUpdate {
                        position: "0".into(),
                        page: Some(0),
                        pages: Some(book.pages as u32),
                        fraction: 0.5,
                        finished: false,
                    },
                );
                eprintln!("[reader smoke] progress saved: {saved:?}");
            }
            Err(e) => eprintln!("[reader smoke] {:?} can't be read: {e}", item.title),
        }
    }
    // A token nobody was given.
    checks.push((
        "made-up token".into(),
        if cfg!(windows) {
            "http://archivist-page.localhost/0123456789abcdef0123456789abcdef%2F0".into()
        } else {
            "archivist-page://localhost/0123456789abcdef0123456789abcdef%2F0".into()
        },
        "fetch",
    ));
    let list = serde_json::to_string(&checks).map_err(|e| e.to_string())?;
    let script = format!(
        r#"(async () => {{
  const out = [];
  for (const [name, url, how] of {list}) {{
    try {{
      if (how === "img") {{
        await new Promise((done) => {{
          const img = new Image();
          img.onload = () => {{ out.push(`${{name}}: picture ${{img.naturalWidth}}x${{img.naturalHeight}}`); done(); }};
          img.onerror = () => {{ out.push(`${{name}}: picture FAILED`); done(); }};
          img.src = url;
        }});
      }} else {{
        const res = await fetch(url);
        const blob = await res.blob();
        out.push(`${{name}}: fetch ${{res.status}} ${{blob.type}} ${{blob.size}} bytes`);
      }}
    }} catch (e) {{ out.push(`${{name}}: error ${{e}}`); }}
  }}
  await window.__TAURI_INTERNALS__.invoke("dev_log", {{ line: out.join(" | ") }});
}})();"#
    );
    let window = app.get_webview_window("main").ok_or("no main window")?;
    window.eval(&script).map_err(|e| e.to_string())?;
    Ok(())
}
