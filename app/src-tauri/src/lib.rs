//! Tauri shell: exposes `archivist-core` to the webview as commands.
//! All filesystem access happens here in Rust; the webview has none.
//! The command contract is `app/src/api/COMMANDS.md`.

mod clues;
mod detail;
mod dto;
mod files;
mod items;
mod menu;
mod recent;
mod review;
mod settings;
mod state;

use archivist_core::{Library, Preset};
use dto::{
    HistoryEntry, Item, ItemPage, ItemQuery, LibraryInfo, LibrarySettings, OntologyNode,
    OntologyTree, PlanPreview, PresetInfo, Proposals, StatsOut,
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
            // Pick up changes made while the library was closed (fast with a warm
            // stat cache), and sort anything new.
            state.with(|open| open.start_scan(&app))?;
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
fn library_stats(state: State<'_, AppState>) -> CmdResult<StatsOut> {
    state.with(|open| {
        let accepted = items::count(
            &open.reader,
            &archivist_core::ItemFilter {
                status: Some("accepted".into()),
                ..Default::default()
            },
        )?;
        Ok(StatsOut {
            base: items::stats(&open.reader)?,
            accepted,
        })
    })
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
    state.with(|open| {
        let mut page = items::items_query(&open.reader, &query)?;
        detail::fill_paths(&open.reader, &mut page.items)?;
        Ok(page)
    })
}

#[tauri::command(async)]
fn item_get(state: State<'_, AppState>, uid: String) -> CmdResult<Item> {
    state.with(|open| {
        let mut item = items::item_get(&open.reader, &uid)?;
        detail::enrich(&open.reader, &mut item)?;
        Ok(item)
    })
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

// ---- Ontology and review ----------------------------------------------------------

#[tauri::command(async)]
fn ontology_tree(state: State<'_, AppState>) -> CmdResult<OntologyTree> {
    state.with(|open| review::ontology_tree(&open.reader, &open.config))
}

#[tauri::command(async)]
fn node_create(
    state: State<'_, AppState>,
    r#type: String,
    name: String,
    parent_id: Option<i64>,
) -> CmdResult<OntologyNode> {
    state.with(|open| {
        open.write(|lib| review::node_create(lib.catalog_mut(), &r#type, &name, parent_id))
    })
}

#[tauri::command(async)]
fn node_confirm(state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    state.with(|open| {
        open.write(|lib| {
            lib.catalog_mut()
                .node_confirm(id)
                .map_err(review::write_err)
        })
    })
}

#[tauri::command(async)]
fn node_rename(state: State<'_, AppState>, id: i64, name: String) -> CmdResult<()> {
    state.with(|open| open.write(|lib| review::node_rename(lib.catalog_mut(), id, &name)))
}

#[tauri::command(async)]
fn node_merge(state: State<'_, AppState>, id: i64, into_id: i64) -> CmdResult<()> {
    state.with(|open| open.write(|lib| review::node_merge(lib.catalog_mut(), id, into_id)))
}

#[tauri::command(async)]
fn node_move(state: State<'_, AppState>, id: i64, parent_id: Option<i64>) -> CmdResult<()> {
    state.with(|open| {
        open.write(|lib| {
            lib.catalog_mut()
                .node_move(id, parent_id)
                .map_err(review::write_err)
        })
    })
}

#[tauri::command(async)]
fn node_reject(state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    state.with(|open| {
        open.write(|lib| {
            lib.catalog_mut()
                .node_reject(id)
                .map(drop)
                .map_err(review::write_err)
        })
    })
}

#[tauri::command(async)]
fn proposals_list(state: State<'_, AppState>) -> CmdResult<Proposals> {
    state.with(|open| review::proposals_list(&open.reader))
}

/// Returns how many items were placed.
#[tauri::command(async)]
fn proposal_accept(
    state: State<'_, AppState>,
    ids: Vec<i64>,
    node_id: Option<i64>,
) -> CmdResult<usize> {
    state.with(|open| open.write(|lib| review::proposal_accept(lib.catalog_mut(), &ids, node_id)))
}

/// Accept every suggestion at or above `min_confidence` (default: the core's "sure"
/// threshold). Returns how many were accepted.
#[tauri::command(async)]
fn proposal_accept_all(
    state: State<'_, AppState>,
    min_confidence: Option<f64>,
) -> CmdResult<usize> {
    let min = min_confidence.unwrap_or(archivist_core::HIGH_CONFIDENCE);
    state
        .with(|open| open.write(|lib| lib.catalog_mut().accept_all(min).map_err(review::write_err)))
}

/// Returns how many items went back to Unsorted.
#[tauri::command(async)]
fn proposal_reject(state: State<'_, AppState>, ids: Vec<i64>) -> CmdResult<usize> {
    state.with(|open| open.write(|lib| review::proposal_reject(lib.catalog_mut(), &ids)))
}

// ---- Not backed by the core yet: empty results so the UI shows empty states. -------

/// Requires an open library, like the real commands will.
fn need_library(state: &AppState) -> CmdResult<()> {
    state.with(|_| Ok(()))
}

const NOT_YET: &str = "This isn't available in this version of Archivist yet.";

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
            node_move,
            node_reject,
            proposals_list,
            proposal_accept,
            proposal_accept_all,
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
