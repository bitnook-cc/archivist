//! The assistant (design §7.5) on the app's side: answers an MCP client queued in the
//! open library's inbox are applied every few seconds (the app is the library's one
//! writer), the app's executable serves MCP when started as `archivist-app mcp <library>`,
//! and the commands behind Library settings › Assistant.

use crate::state::AppState;
use archivist_core::{
    assistant::{self, ImportReport, Progress},
    thumbs::RenderConfig,
};
use serde::Serialize;
use std::{path::Path, time::Duration};
use tauri::{AppHandle, Emitter, Manager, Runtime, State};

/// Answers applied (and the ones that failed): the library's lists and tags changed.
pub const IMPORTED_EVENT: &str = "assistant://imported";
/// How often the inbox is looked at.
const POLL: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    pub session: u64,
    pub applied: usize,
    pub failed: Vec<String>,
}

/// Apply the open library's queued answers now, if it is idle. `None`: nothing to do.
pub fn import_now(state: &AppState) -> Option<(u64, ImportReport)> {
    state
        .with(|open| {
            let meta = open.root.join(archivist_core::META_DIR);
            if assistant::queued_uids(&meta).is_empty() || open.scanning() || open.organizing() {
                return Ok(None);
            }
            let session = open.session;
            open.write(|lib| lib.assistant_import().map_err(|e| e.to_string()))
                .map(|report| Some((session, report)))
        })
        .ok()
        .flatten()
}

/// Look at the inbox every few seconds for the app's lifetime.
pub fn start<R: Runtime>(app: &AppHandle<R>) {
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("archivist-assistant".into())
        .spawn(move || loop {
            std::thread::sleep(POLL);
            let state = app.state::<AppState>();
            if let Some((session, report)) = import_now(&state) {
                if report.applied > 0 || !report.failed.is_empty() {
                    let _ = app.emit(
                        IMPORTED_EVENT,
                        Imported {
                            session,
                            applied: report.applied,
                            failed: report.failed,
                        },
                    );
                }
            }
        });
    if spawned.is_err() {
        eprintln!("archivist: could not start the assistant's inbox watcher");
    }
}

/// `archivist-app mcp <library>`: serve MCP on stdin / stdout for the library and exit.
/// Started by an MCP client (Claude Desktop, Claude Code), never by the user.
pub fn serve_mcp(root: &Path) -> i32 {
    let renderer = find_renderer();
    let stdin = std::io::stdin();
    match archivist_core::mcp::serve(root, renderer, stdin.lock(), std::io::stdout()) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("archivist: {e}");
            1
        }
    }
}

/// The page renderer next to this executable (as the app finds it, without Tauri).
fn find_renderer() -> Option<RenderConfig> {
    use archivist_core::thumbs::render::{helper_file_name, PDFIUM_LIBRARY};
    if let Some(config) = RenderConfig::from_env().filter(RenderConfig::is_available) {
        return Some(config);
    }
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_owned();
    let helper = exe_dir.join(helper_file_name());
    let libraries = [
        exe_dir.join("pdfium").join(PDFIUM_LIBRARY),
        exe_dir.join("../Resources/pdfium").join(PDFIUM_LIBRARY),
        exe_dir.join("../Frameworks").join(PDFIUM_LIBRARY),
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resources/pdfium")
            .join(PDFIUM_LIBRARY),
    ];
    RenderConfig::find(libraries.into_iter().map(|lib| (helper.clone(), lib)))
}

/// Settings › Assistant: what the MCP client is started with, and how far it got.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantStatus {
    /// This computer lets the assistant read the library's files.
    pub allowed: bool,
    pub progress: Progress,
    /// The executable an MCP client starts, and its arguments.
    pub command: String,
    pub args: Vec<String>,
}

#[tauri::command(async)]
pub fn assistant_status(state: State<'_, AppState>) -> Result<AssistantStatus, String> {
    let (root, id) = state.with(|open| Ok((open.root.clone(), open.config.id.clone())))?;
    let reader = archivist_core::ReadOnlyLibrary::open(&root).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let root = std::path::absolute(&root).unwrap_or(root);
    Ok(AssistantStatus {
        allowed: assistant::allowed(&id),
        progress: reader.assistant_progress().map_err(|e| e.to_string())?,
        command: exe.to_string_lossy().into_owned(),
        args: vec!["mcp".into(), root.to_string_lossy().into_owned()],
    })
}

/// Let the assistant read the open library's files on this computer, or not.
#[tauri::command(async)]
pub fn assistant_allow(state: State<'_, AppState>, allow: bool) -> Result<AssistantStatus, String> {
    let id = state.with(|open| Ok(open.config.id.clone()))?;
    assistant::set_allowed(&id, allow).map_err(|e| e.to_string())?;
    assistant_status(state)
}

/// Forget every answer of the assistant (its tags go, every item is pending again).
#[tauri::command(async)]
pub fn assistant_reset(state: State<'_, AppState>, session: Option<u64>) -> Result<usize, String> {
    state.with_session(session, |open| {
        open.write(|lib| lib.assistant_reset().map_err(|e| e.to_string()))
    })
}
