//! Tauri shell: exposes `archivist-core` to the webview as commands.
//! All filesystem access happens here in Rust; the webview has none.

use archivist_core::{Library, Preset};
use serde::Serialize;
use std::path::PathBuf;

/// Errors are sent to the frontend as plain messages.
type CmdResult<T> = Result<T, String>;

#[derive(Serialize)]
struct LibraryInfo {
    root: PathBuf,
    name: String,
    kind: String,
    levels: Vec<String>,
    template: String,
}

impl From<&Library> for LibraryInfo {
    fn from(library: &Library) -> Self {
        let config = library.config();
        LibraryInfo {
            root: library.root().to_owned(),
            name: config.name.clone(),
            kind: config.kind.clone(),
            levels: config.schema.levels.clone(),
            template: config.schema.template.clone(),
        }
    }
}

#[derive(Serialize)]
struct PresetInfo {
    id: String,
    label: String,
    description: String,
}

#[tauri::command]
fn core_version() -> &'static str {
    archivist_core::VERSION
}

#[tauri::command]
fn presets() -> Vec<PresetInfo> {
    Preset::all()
        .into_iter()
        .map(|p| PresetInfo {
            id: p.id,
            label: p.label,
            description: p.description,
        })
        .collect()
}

#[tauri::command]
fn library_create(root: PathBuf, name: String, kind: String) -> CmdResult<LibraryInfo> {
    Library::create(&root, &name, &kind)
        .map(|l| LibraryInfo::from(&l))
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn library_open(root: PathBuf) -> CmdResult<LibraryInfo> {
    let root = Library::find(&root).unwrap_or(root);
    Library::open(&root)
        .map(|l| LibraryInfo::from(&l))
        .map_err(|e| e.to_string())
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            core_version,
            presets,
            library_create,
            library_open
        ])
        .run(tauri::generate_context!())
        .expect("error while running Archivist");
}
