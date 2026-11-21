//! Tauri shell: exposes `archivist-core` to the webview as commands.
//! All filesystem access happens here in Rust; the webview has none.
//! The command contract is `app/src/api/COMMANDS.md`.

mod dto;
mod files;
mod items;
mod menu;
mod recent;
mod settings;
mod state;

use archivist_core::{Library, Preset};
use dto::{
    HistoryEntry, Item, ItemPage, ItemQuery, LibraryInfo, LibrarySettings, LibraryStats,
    OntologyNode, OntologyTree, PlanPreview, PresetInfo, Proposals,
};
use recent::{RecentLibrary, RecentStore};
use state::{open_error, AppState, OpenLibrary};
use std::path::PathBuf;
use tauri::{AppHandle, Manager, RunEvent, Runtime, State};
use tauri_plugin_opener::OpenerExt;

/// Errors are sent to the frontend as plain messages.
type CmdResult<T> = Result<T, String>;

// Commands that touch the disk or the catalog are `async` so they run off the main
// (UI) thread.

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

/// Bookkeeping after a library became the open one.
fn opened<R: Runtime>(app: &AppHandle<R>, info: &LibraryInfo, item_count: Option<u64>) {
    app.state::<RecentStore>()
        .touch(&info.root, &info.name, &info.kind, item_count);
    menu::set_library_open(app, true);
}

fn item_count(open: &OpenLibrary) -> Option<u64> {
    open.reader.stats().ok().map(|s| s.items)
}

#[tauri::command(async)]
fn library_create<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    root: PathBuf,
    name: String,
    kind: String,
) -> CmdResult<LibraryInfo> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Please give the library a name.".into());
    }
    if let Some(outer) = Library::find(&root).filter(|outer| *outer != root) {
        return Err(format!(
            "This folder is inside the library at {}. Open that library instead, or pick another folder.",
            outer.display()
        ));
    }
    let info = state.replace(|| {
        let library = Library::create(&root, name, &kind).map_err(open_error)?;
        OpenLibrary::new(library)
    });
    let info = match info {
        Ok(info) => info,
        Err(e) => {
            menu::set_library_open(&app, false);
            return Err(e);
        }
    };
    opened(&app, &info, Some(0));
    // First scan starts right away; the UI's own scan_start call is then a no-op.
    state.with(|open| open.start_scan(&app))?;
    Ok(info)
}

#[tauri::command(async)]
fn library_open<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    root: PathBuf,
) -> CmdResult<LibraryInfo> {
    let root = Library::find(&root).unwrap_or(root);
    {
        // Opening the library that is already open just returns it.
        let guard = state.guard();
        if let Some(open) = guard.as_ref().filter(|o| o.root == root) {
            return Ok(open.info());
        }
    }
    let result = state.replace(|| OpenLibrary::new(Library::open(&root).map_err(open_error)?));
    match result {
        Ok(info) => {
            let count = state.with(|o| Ok(item_count(o))).ok().flatten();
            opened(&app, &info, count);
            Ok(info)
        }
        Err(e) => {
            menu::set_library_open(&app, false);
            Err(e)
        }
    }
}

#[tauri::command(async)]
fn library_close<R: Runtime>(app: AppHandle<R>, state: State<'_, AppState>) {
    state.close();
    menu::set_library_open(&app, false);
}

#[tauri::command(async)]
fn library_recent<R: Runtime>(app: AppHandle<R>) -> Vec<RecentLibrary> {
    app.state::<RecentStore>().list()
}

#[tauri::command(async)]
fn library_stats(state: State<'_, AppState>) -> CmdResult<LibraryStats> {
    state.with(|open| items::stats(&open.reader))
}

#[tauri::command(async)]
fn scan_start<R: Runtime>(app: AppHandle<R>, state: State<'_, AppState>) -> CmdResult<()> {
    state.with(|open| open.start_scan(&app))
}

#[tauri::command(async)]
fn scan_cancel(state: State<'_, AppState>) -> CmdResult<()> {
    state.with(|open| {
        open.cancel_scan();
        Ok(())
    })
}

#[tauri::command(async)]
fn items_query(state: State<'_, AppState>, query: ItemQuery) -> CmdResult<ItemPage> {
    state.with(|open| items::items_query(&open.reader, &query))
}

#[tauri::command(async)]
fn item_get(state: State<'_, AppState>, uid: String) -> CmdResult<Item> {
    state.with(|open| items::item_get(&open.reader, &uid))
}

#[tauri::command(async)]
fn settings_get(state: State<'_, AppState>) -> CmdResult<LibrarySettings> {
    state.with(|open| settings::get(&open.root, &open.config))
}

#[tauri::command(async)]
fn settings_save<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    settings: LibrarySettings,
) -> CmdResult<LibraryInfo> {
    let root = state.with(|open| {
        if open.scanning() {
            return Err("Please wait for the scan to finish before changing settings.".into());
        }
        settings::save(&open.root, &settings)?;
        Ok(open.root.clone())
    })?;
    // Reopen so the core picks up the new config (and re-syncs node types).
    let result = state.replace(|| OpenLibrary::new(Library::open(&root).map_err(open_error)?));
    match result {
        Ok(info) => {
            app.state::<RecentStore>()
                .update(&info.root, Some(&info.name), None);
            Ok(info)
        }
        Err(e) => {
            menu::set_library_open(&app, false);
            Err(e)
        }
    }
}

/// Resolve a library-relative path the webview sent, refusing anything that is not a
/// catalogued file inside the open library.
fn catalogued_path(state: &AppState, path: &str) -> CmdResult<PathBuf> {
    state.with(|open| {
        let abs = files::resolve(&open.root, path)?;
        if !items::is_catalogued(&open.reader, path)? {
            return Err("That file isn't part of this library.".into());
        }
        Ok(abs)
    })
}

#[tauri::command(async)]
fn open_path<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    path: String,
) -> CmdResult<()> {
    let abs = catalogued_path(&state, &path)?;
    app.opener()
        .open_path(abs.to_string_lossy(), None::<&str>)
        .map_err(|e| format!("Couldn't open the file ({e})."))
}

#[tauri::command(async)]
fn reveal_path<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    path: String,
) -> CmdResult<()> {
    let abs = catalogued_path(&state, &path)?;
    app.opener()
        .reveal_item_in_dir(abs)
        .map_err(|e| format!("Couldn't show the file ({e})."))
}

// ---- Not backed by the core yet: empty results so the UI shows empty states. -------

/// Requires an open library, like the real commands will.
fn need_library(state: &AppState) -> CmdResult<()> {
    state.with(|_| Ok(()))
}

const NOT_YET: &str = "This isn't available in this version of Archivist yet.";

// TODO(M2): ontology tree from the catalog (node types + nodes with counts).
#[tauri::command(async)]
fn ontology_tree(state: State<'_, AppState>) -> CmdResult<OntologyTree> {
    need_library(&state)?;
    Ok(OntologyTree::default())
}

// TODO(M2): ontology editing.
#[tauri::command(async)]
fn node_create(
    state: State<'_, AppState>,
    r#type: String,
    name: String,
    parent_id: Option<i64>,
) -> CmdResult<OntologyNode> {
    need_library(&state)?;
    let _ = (r#type, name, parent_id);
    Err(NOT_YET.into())
}

// TODO(M2)
#[tauri::command(async)]
fn node_confirm(state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    need_library(&state)?;
    let _ = id;
    Err(NOT_YET.into())
}

// TODO(M2)
#[tauri::command(async)]
fn node_rename(state: State<'_, AppState>, id: i64, name: String) -> CmdResult<()> {
    need_library(&state)?;
    let _ = (id, name);
    Err(NOT_YET.into())
}

// TODO(M2)
#[tauri::command(async)]
fn node_merge(state: State<'_, AppState>, id: i64, into_id: i64) -> CmdResult<()> {
    need_library(&state)?;
    let _ = (id, into_id);
    Err(NOT_YET.into())
}

// TODO(M2)
#[tauri::command(async)]
fn node_reject(state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    need_library(&state)?;
    let _ = id;
    Err(NOT_YET.into())
}

// TODO(M2): suggestions awaiting review.
#[tauri::command(async)]
fn proposals_list(state: State<'_, AppState>) -> CmdResult<Proposals> {
    need_library(&state)?;
    Ok(Proposals::default())
}

// TODO(M2)
#[tauri::command(async)]
fn proposal_accept(
    state: State<'_, AppState>,
    ids: Vec<i64>,
    node_id: Option<i64>,
) -> CmdResult<()> {
    need_library(&state)?;
    let _ = (ids, node_id);
    Err(NOT_YET.into())
}

// TODO(M2)
#[tauri::command(async)]
fn proposal_reject(state: State<'_, AppState>, ids: Vec<i64>) -> CmdResult<()> {
    need_library(&state)?;
    let _ = ids;
    Err(NOT_YET.into())
}

// TODO(M3): build a real filing plan. An empty plan shows "nothing to organize".
#[tauri::command(async)]
fn plan_build(state: State<'_, AppState>) -> CmdResult<PlanPreview> {
    need_library(&state)?;
    Ok(PlanPreview {
        id: "plan_empty".into(),
        moves: Vec::new(),
        collisions: Vec::new(),
        new_folders: 0,
    })
}

// TODO(M3): apply with `plan://progress` events.
#[tauri::command(async)]
fn plan_apply(
    state: State<'_, AppState>,
    plan_id: String,
    exclude: Vec<String>,
) -> CmdResult<HistoryEntry> {
    need_library(&state)?;
    let _ = (plan_id, exclude);
    Err(NOT_YET.into())
}

// TODO(M3)
#[tauri::command(async)]
fn plan_undo(state: State<'_, AppState>, history_id: String) -> CmdResult<()> {
    need_library(&state)?;
    let _ = history_id;
    Err(NOT_YET.into())
}

// TODO(M3): applied plans from the journal.
#[tauri::command(async)]
fn history_list(state: State<'_, AppState>) -> CmdResult<Vec<HistoryEntry>> {
    need_library(&state)?;
    Ok(Vec::new())
}

/// Commands and state, shared by the app and the IPC tests.
fn with_commands<R: Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            core_version,
            presets,
            library_create,
            library_open,
            library_close,
            library_recent,
            library_stats,
            scan_start,
            scan_cancel,
            items_query,
            item_get,
            ontology_tree,
            node_create,
            node_confirm,
            node_rename,
            node_merge,
            node_reject,
            proposals_list,
            proposal_accept,
            proposal_reject,
            plan_build,
            plan_apply,
            plan_undo,
            history_list,
            settings_get,
            settings_save,
            open_path,
            reveal_path,
        ])
}

pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .setup(|app| {
            let recent_file = app
                .path()
                .app_config_dir()
                .ok()
                .map(|d| d.join("recent.json"));
            app.manage(RecentStore::new(recent_file));
            let menu = menu::build(app.handle())?;
            app.set_menu(menu)?;
            app.on_menu_event(menu::on_event);
            Ok(())
        });
    let app = with_commands(builder)
        .build(tauri::generate_context!())
        .expect("error while building Archivist");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            // Stop a running scan cleanly and release the library lock.
            app.state::<AppState>().close();
        }
    });
}

/// Hooks for the IPC integration tests (`tests/ipc.rs`); not an API.
#[doc(hidden)]
pub mod testing {
    pub use crate::recent::RecentStore;
    pub use crate::state::{open_error, SCAN_EVENT};

    pub fn with_commands<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
        crate::with_commands(builder)
    }
}
