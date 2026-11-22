//! App updates (design §10): the Tauri updater plugin, checking GitHub Releases.
//!
//! The update signing key's public half is supplied by the release workflow
//! (`plugins.updater.pubkey` in `tauri.conf.json`, empty in the repository). Without
//! it, as in dev builds, the plugin is not registered and the webview's update check
//! is a quiet no-op (`updater_enabled` answers false).

use crate::state::AppState;
use tauri::{AppHandle, Manager, Runtime, State};

/// Whether this build can update itself (a public key is configured).
pub struct UpdaterEnabled(pub bool);

fn configured_pubkey<R: Runtime>(app: &tauri::App<R>) -> bool {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|c| c.get("pubkey"))
        .and_then(|k| k.as_str())
        .is_some_and(|k| !k.trim().is_empty())
}

/// Register the updater plugin when a public key is configured.
pub fn init<R: Runtime>(app: &mut tauri::App<R>) -> Result<(), Box<dyn std::error::Error>> {
    let enabled = configured_pubkey(app);
    if enabled {
        app.handle()
            .plugin(tauri_plugin_updater::Builder::new().build())?;
    }
    app.manage(UpdaterEnabled(enabled));
    Ok(())
}

#[tauri::command]
pub fn updater_enabled<R: Runtime>(app: AppHandle<R>) -> bool {
    app.try_state::<UpdaterEnabled>().is_some_and(|u| u.0)
}

/// Get ready for an update to be installed: on Windows the installer ends the process
/// directly, so the scan, look-ups and the library lock are stopped cleanly first (S18).
/// Refused while files are being organized. The library is closed afterwards.
#[tauri::command(async)]
pub fn app_prepare_update<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.ensure_replaceable()?;
    state.shutdown(std::time::Duration::from_secs(5));
    crate::menu::set_library_open(&app, false);
    Ok(())
}

/// Restart the app (after an update was installed). Refused while files are being
/// organized; a running scan is stopped cleanly on exit.
#[tauri::command(async)]
pub fn app_restart<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.ensure_replaceable()?;
    app.restart()
}
