//! Native app menu. Custom items emit `menu://<id>` events that the frontend handles
//! (see `app/src/state/useMenuEvents.ts`); predefined items (copy, quit, …) are native.

use tauri::{
    menu::{Menu, MenuEvent, MenuItem, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder},
    AppHandle, Emitter, Manager, Runtime,
};

/// Items that only make sense while a library is open.
pub struct LibraryItems<R: Runtime>(Vec<MenuItem<R>>);

fn item<R: Runtime>(
    app: &AppHandle<R>,
    id: &str,
    label: &str,
    accel: Option<&str>,
    enabled: bool,
) -> tauri::Result<MenuItem<R>> {
    let mut b = MenuItemBuilder::with_id(id, label).enabled(enabled);
    if let Some(a) = accel {
        b = b.accelerator(a);
    }
    b.build(app)
}

/// Build the menu and register the library-dependent items as managed state.
/// Shortcuts that the webview also handles (Ctrl/Cmd+, and +F) are idempotent, so a
/// double delivery is harmless; Rescan has none because Ctrl+R / F5 reload the webview.
pub fn build<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let new = item(
        app,
        "new-library",
        "New Library…",
        Some("CmdOrCtrl+N"),
        true,
    )?;
    let open = item(
        app,
        "open-library",
        "Open Library…",
        Some("CmdOrCtrl+O"),
        true,
    )?;
    // On macOS Cmd+W closes the window (Window menu).
    let close_accel = (!cfg!(target_os = "macos")).then_some("CmdOrCtrl+W");
    let close = item(app, "close-library", "Close Library", close_accel, false)?;
    let delete = item(app, "delete-library", "Delete Library…", None, false)?;
    let rescan = item(app, "rescan", "Rescan Library", None, false)?;
    let settings = item(app, "settings", "Settings…", Some("CmdOrCtrl+,"), false)?;
    let find = item(app, "find", "Find…", Some("CmdOrCtrl+F"), false)?;
    let inspector = item(
        app,
        "toggle-inspector",
        "Show or Hide Inspector",
        None,
        false,
    )?;

    let edit = SubmenuBuilder::new(app, "Edit")
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;

    let menu = if cfg!(target_os = "macos") {
        let app_menu = SubmenuBuilder::new(app, "Archivist")
            .about(None)
            .separator()
            .item(&settings)
            .separator()
            .services()
            .separator()
            .hide()
            .hide_others()
            .show_all()
            .separator()
            .quit()
            .build()?;
        let file = SubmenuBuilder::new(app, "File")
            .item(&new)
            .item(&open)
            .separator()
            .item(&rescan)
            .separator()
            .item(&close)
            .item(&delete)
            .build()?;
        let view = SubmenuBuilder::new(app, "View")
            .item(&find)
            .item(&inspector)
            .separator()
            .item(&PredefinedMenuItem::fullscreen(app, None)?)
            .build()?;
        let window = SubmenuBuilder::new(app, "Window")
            .minimize()
            .maximize()
            .separator()
            .close_window()
            .build()?;
        Menu::with_items(app, &[&app_menu, &file, &edit, &view, &window])?
    } else {
        let file = SubmenuBuilder::new(app, "File")
            .item(&new)
            .item(&open)
            .separator()
            .item(&rescan)
            .item(&settings)
            .separator()
            .item(&close)
            .item(&delete)
            .separator()
            .quit()
            .build()?;
        let view = SubmenuBuilder::new(app, "View")
            .item(&find)
            .item(&inspector)
            .build()?;
        let help = SubmenuBuilder::new(app, "Help").about(None).build()?;
        Menu::with_items(app, &[&file, &edit, &view, &help])?
    };

    app.manage(LibraryItems(vec![
        close, delete, rescan, settings, find, inspector,
    ]));
    Ok(menu)
}

/// Forward custom menu items to the webview as `menu://<id>`.
pub fn on_event<R: Runtime>(app: &AppHandle<R>, event: MenuEvent) {
    let id = event.id().as_ref();
    if id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        let _ = app.emit(&format!("menu://{id}"), ());
    }
}

/// Enable or disable the library-only items.
pub fn set_library_open<R: Runtime>(app: &AppHandle<R>, open: bool) {
    if let Some(items) = app.try_state::<LibraryItems<R>>() {
        for item in &items.0 {
            let _ = item.set_enabled(open);
        }
    }
}
