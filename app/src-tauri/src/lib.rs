//! Tauri shell: exposes `archivist-core` to the webview as commands.
//! All filesystem access happens here in Rust; the webview has none.
//! The command contract is `app/src/api/COMMANDS.md`.

mod assistant;
mod cloud;
mod clues;
mod detail;
mod dto;
mod files;
mod indexing;
mod items;
mod lookups;
mod mcp_clients;
mod menu;
mod organize;
mod reader;
mod reader_log;
mod recent;
mod resort;
mod review;
mod search;
mod settings;
mod smoke;
mod state;
mod tags;
mod thumbs;
mod updates;
mod watch;

use archivist_core::{Library, PlanScope, Preset};
use dto::{
    AiModel, BackupRef, BackupRestored, CloudPlan, CloudProgress, CloudScope, Facet, FacetCounts,
    FilingResult, HistoryEntry, Item, ItemPage, ItemQuery, ItemTag, LibraryDeleted, LibraryInfo,
    LibrarySettings, LookupAdded, LookupDraft, LookupProgress, Lookups, OntologyNode, OntologyTree,
    OpenOutcome, PlanPreview, PresetInfo, Proposals, ReaderBook, ReaderPosition, ReaderState,
    ScanProgress, StatsOut, TagValue,
};
use organize::Progress;
use recent::{RecentLibrary, RecentStore};
use state::{open_error, AppState, OpenLibrary};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};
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

/// Show the native folder dialog. The webview never gets filesystem access: library
/// commands only accept folders picked here (or on the recent list).
#[tauri::command(async)]
fn folder_pick<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    title: String,
) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    // Picking again (e.g. "Change…" after a mis-click) starts next to the last choice,
    // in its parent folder, rather than inside it.
    static LAST_PICK: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
    let mut dialog = app.dialog().file().set_title(title);
    let start = LAST_PICK
        .lock()
        .ok()
        .and_then(|last| last.as_deref().and_then(|p| p.parent()).map(PathBuf::from));
    if let Some(start) = start {
        dialog = dialog.set_directory(start);
    }
    let path = dialog.blocking_pick_folder()?.into_path().ok()?;
    if let Ok(mut last) = LAST_PICK.lock() {
        *last = Some(path.clone());
    }
    state.allow(path.clone());
    Some(path.to_string_lossy().into_owned())
}

/// What the picked folder `root` seems to hold, by its files' names, to suggest a type
/// for a new library.
#[tauri::command(async)]
fn folder_guess(
    state: State<'_, AppState>,
    root: PathBuf,
) -> CmdResult<archivist_core::preset::FolderGuess> {
    if !state.picked(&root) {
        return Err(NOT_PICKED.into());
    }
    Ok(archivist_core::preset::guess_folder(&root))
}

const NOT_PICKED: &str = "Please choose the folder again.";

/// Bookkeeping after a library became the open one.
fn opened<R: Runtime>(app: &AppHandle<R>, info: &LibraryInfo, item_count: Option<u64>) {
    app.state::<RecentStore>()
        .touch(&info.root, &info.name, &info.kind, item_count);
    menu::set_library_open(app, true);
    // Covers are served on `archivist-thumb`, from the open library's thumbs folder only.
    let _ = std::fs::create_dir_all(thumbs::cache(&info.root).dir());
}

/// Only the app's own pages are ever shown in the window (S14): a file dropped on it, or a
/// link in a book, never replaces the app. Book pages are `blob:` frames.
fn navigation_allowed(url: &tauri::Url) -> bool {
    match url.scheme() {
        "tauri" | "blob" | "about" => true,
        "http" | "https" => {
            let host = url.host_str().unwrap_or_default();
            host == "tauri.localhost"
                || (cfg!(debug_assertions) && matches!(host, "localhost" | "127.0.0.1"))
        }
        _ => false,
    }
}

#[tauri::command(async)]
fn library_create<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    root: PathBuf,
    name: String,
    kind: String,
    organize: Option<bool>,
) -> CmdResult<LibraryInfo> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Please give the library a name.".into());
    }
    if !state.picked(&root) {
        return Err(NOT_PICKED.into());
    }
    if let Some(outer) = Library::find(&root).filter(|outer| *outer != root) {
        return Err(format!(
            "This folder is inside the library at {}. Open that library instead, or pick another folder.",
            outer.display()
        ));
    }
    state.ensure_replaceable()?;
    // Open the new library first; the old one stays open if this fails (S1).
    let mut created = Library::create(&root, name, &kind).map_err(open_error)?;
    if !organize.unwrap_or(false) {
        settings::start_without_moving(&mut created)?;
    }
    let new = OpenLibrary::new(created)?;
    let info = state.install(new);
    opened(&app, &info, Some(0));
    // The first scan starts right away; this is the only place that starts it.
    state.with(|open| {
        open.watch_takeover(&app);
        open.start_watch(&app);
        open.start_first_scan(&app)
    })?;
    Ok(info)
}

/// The newest snapshot of the library at `root`, if any.
fn latest_backup(root: &Path) -> Option<BackupRef> {
    archivist_core::backup::list(root)
        .ok()?
        .into_iter()
        .next()
        .map(backup_ref)
}

fn backup_ref(b: archivist_core::BackupInfo) -> BackupRef {
    BackupRef {
        id: b.id,
        created_at: recent::iso_from_unix(u64::try_from(b.created).unwrap_or(0)),
        size: b.size,
    }
}

/// Open the library at `root` (already checked as allowed) and make it the open one.
/// Problems the user can resolve come back as an outcome, not an error.
fn open_root<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    root: PathBuf,
    force: bool,
) -> CmdResult<OpenOutcome> {
    open_root_with(app, state, root, force, false)
}

/// [`open_root`]; with `new_catalog`, a library whose records are missing starts new,
/// empty ones (the user chose it).
fn open_root_with<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    root: PathBuf,
    force: bool,
    new_catalog: bool,
) -> CmdResult<OpenOutcome> {
    // Opening the library that is already open just returns it.
    if let Some(info) = state.open_at(&root) {
        return Ok(OpenOutcome::Opened { info });
    }
    state.ensure_replaceable()?;
    if !root.is_dir() {
        return Err(state::NOT_FOUND.into());
    }
    use archivist_core::Error as E;
    // Open the new library first; the old one stays open if this fails (S1).
    let options = archivist_core::OpenOptions { force };
    let opening = if new_catalog {
        Library::open_new_catalog(&root, options)
    } else {
        Library::open_with(&root, options)
    };
    let library = match opening {
        Ok(library) => library,
        Err(E::OpenElsewhere { host, since }) => {
            return Ok(OpenOutcome::OpenElsewhere {
                host,
                since: recent::iso_from_unix(u64::try_from(since).unwrap_or(0)),
            })
        }
        Err(e @ (E::CatalogDamaged { .. } | E::WrongCatalog { .. } | E::CatalogMissing { .. })) => {
            return Ok(OpenOutcome::CatalogDamaged {
                wrong_library: matches!(e, E::WrongCatalog { .. }),
                missing: matches!(e, E::CatalogMissing { .. }),
                backup: latest_backup(&root),
            })
        }
        Err(e) => return Err(open_error(e)),
    };
    let new = OpenLibrary::new(library)?;
    let count = new.read().stats().ok().map(|s| s.items);
    let info = state.install(new);
    opened(app, &info, count);
    // Pick up changes made while the library was closed (fast with a warm stat
    // cache), and sort anything new. Held back while an organize was interrupted.
    state.with(|open| {
        open.watch_takeover(app);
        open.start_watch(app);
        open.start_first_scan(app)
    })?;
    Ok(OpenOutcome::Opened { info })
}

/// The webview may only name folders picked in the dialog or on the recent list (S9).
fn allowed_root<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    root: PathBuf,
) -> CmdResult<PathBuf> {
    let picked = state.picked(&root);
    let root = Library::find(&root).unwrap_or(root);
    if !picked && !app.state::<RecentStore>().contains(&root) {
        return Err(NOT_PICKED.into());
    }
    Ok(root)
}

/// Open a library. `force`: open even though another computer seems to have it open
/// (the user chose "Open anyway").
#[tauri::command(async)]
fn library_open<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    root: PathBuf,
    force: Option<bool>,
) -> CmdResult<OpenOutcome> {
    let root = allowed_root(&app, &state, root)?;
    open_root(&app, &state, root, force.unwrap_or(false))
}

/// Replace the catalog of a library that is not open with snapshot `id`, then open
/// it (D3: offered when the catalog is damaged).
#[tauri::command(async)]
fn library_restore_backup<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    root: PathBuf,
    id: String,
    force: Option<bool>,
) -> CmdResult<OpenOutcome> {
    let root = allowed_root(&app, &state, root)?;
    if state.open_at(&root).is_some() {
        return Err("Please close this library first.".into());
    }
    let force = force.unwrap_or(false);
    // Another computer seems to have it open: the same choice as when opening ("Restore
    // anyway" calls this again with `force`).
    match archivist_core::backup::restore_with(&root, &id, archivist_core::OpenOptions { force }) {
        Err(archivist_core::Error::OpenElsewhere { host, since }) => {
            return Ok(OpenOutcome::OpenElsewhere {
                host,
                since: recent::iso_from_unix(u64::try_from(since).unwrap_or(0)),
            })
        }
        other => other.map_err(restore_err)?,
    }
    open_root(&app, &state, root, force)
}

/// Open a library whose records are missing with new, empty ones (the user chose "Start
/// new, empty records"; offered with `catalog-damaged` and `missing`).
#[tauri::command(async)]
fn library_new_catalog<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    root: PathBuf,
    force: Option<bool>,
) -> CmdResult<OpenOutcome> {
    let root = allowed_root(&app, &state, root)?;
    open_root_with(&app, &state, root, force.unwrap_or(false), true)
}

fn restore_backup(root: &Path, id: &str) -> CmdResult<()> {
    archivist_core::backup::restore(root, id).map_err(restore_err)
}

fn restore_err(e: archivist_core::Error) -> String {
    match e {
        archivist_core::Error::BackupNotFound(_) => {
            "That backup no longer exists. Try refreshing.".to_owned()
        }
        archivist_core::Error::Locked(_) => {
            "This library is open in another Archivist window.".to_owned()
        }
        archivist_core::Error::OpenElsewhere { host, .. } => {
            format!("This library is open on {host}. Close it there before restoring a backup.")
        }
        archivist_core::Error::WrongCatalog { .. } => {
            "That backup belongs to another library.".to_owned()
        }
        other => format!("The backup couldn't be restored ({other})."),
    }
}

/// Catalog snapshots of the open library, newest first.
#[tauri::command(async)]
fn backups_list(state: State<'_, AppState>) -> CmdResult<Vec<BackupRef>> {
    let root = state.with(|open| Ok(open.root.clone()))?;
    archivist_core::backup::list(&root)
        .map(|l| l.into_iter().map(backup_ref).collect())
        .map_err(|e| format!("Couldn't list the backups ({e})."))
}

/// Put the open library's catalog back to snapshot `id` (closes and reopens it). Once
/// the library was closed this never fails: the outcome says whether it is open again
/// (a new session) or closed (S16), and `error` why the restore itself didn't work.
#[tauri::command(async)]
fn backup_restore<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    id: String,
) -> CmdResult<BackupRestored> {
    let root = state.with_session(session, |open| {
        open.idle()?;
        Ok(open.root.clone())
    })?;
    state.close()?;
    menu::set_library_open(&app, false);
    let error = restore_backup(&root, &id).err();
    // Reopen either way, so a failed restore leaves the library as it was.
    let outcome = open_root(&app, &state, root, false)
        .unwrap_or_else(|message| OpenOutcome::Closed { message });
    Ok(BackupRestored { outcome, error })
}

#[tauri::command(async)]
fn library_close<R: Runtime>(app: AppHandle<R>, state: State<'_, AppState>) -> CmdResult<()> {
    state.close()?;
    menu::set_library_open(&app, false);
    Ok(())
}

/// Delete the open library (design §3, "Deleting a library"): refused like other changes
/// while a scan, Organize or look-ups run, while an Organize run is interrupted or
/// another computer has it open (the library stays open then). Otherwise the library is
/// closed the same way as `library_close` (scan, thumbnails, reader, indexing, look-ups,
/// cloud and heartbeat stop), then the core deletes its search index and `.archivist`.
/// The user's files are never touched. When deleting fails after the library was
/// closed, `error` says why.
#[tauri::command(async)]
fn library_delete<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
) -> CmdResult<LibraryDeleted> {
    let open = state.take_for_delete(session)?;
    menu::set_library_open(&app, false);
    let root = open.root.clone();
    let name = open.config.name.clone();
    let closed_only = |error: String| LibraryDeleted {
        name: name.clone(),
        root: root.display().to_string(),
        error: Some(error),
        ..LibraryDeleted::default()
    };
    let Some(library) = open.into_library() else {
        return Ok(closed_only(
            "Archivist couldn't stop its work on this library in time. The library was closed, not deleted. Please try again."
                .into(),
        ));
    };
    match library.delete() {
        Ok(report) => {
            app.state::<RecentStore>().remove(&root);
            Ok(LibraryDeleted {
                name: report.name,
                root: report.root.display().to_string(),
                index_bytes: report.index_bytes,
                meta_bytes: report.meta_bytes,
                leftover: report.leftover.map(|p| p.display().to_string()),
                error: None,
            })
        }
        Err(e) => Ok(closed_only(format!(
            "{} The library was closed, not deleted.",
            state::delete_error(e)
        ))),
    }
}

#[tauri::command(async)]
fn library_recent<R: Runtime>(app: AppHandle<R>) -> Vec<RecentLibrary> {
    app.state::<RecentStore>().list()
}

#[tauri::command(async)]
fn library_recent_remove<R: Runtime>(app: AppHandle<R>, root: PathBuf) {
    app.state::<RecentStore>().remove(&root);
}

#[tauri::command(async)]
fn library_stats(state: State<'_, AppState>) -> CmdResult<StatsOut> {
    // The state mutex only long enough to take a handle (S15): cancels and other commands
    // never wait for these counts.
    let (reader, config, roots) =
        state.with(|open| Ok((open.read_handle(), open.config.clone(), open.roots.clone())))?;
    let reader = state::lock(&reader);
    let accepted = items::count(
        &reader,
        &archivist_core::ItemFilter {
            status: Some("accepted".into()),
            ..Default::default()
        },
    )?;
    let mut base = items::stats(&reader)?;
    base.to_organize = organize::to_organize(&reader, &config, &roots);
    Ok(StatsOut { base, accepted })
}

#[tauri::command(async)]
fn scan_start<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    auto: Option<bool>,
) -> CmdResult<()> {
    state.with_session(session, |open| {
        open.start_scan_as(&app, false, auto.unwrap_or(false))
    })
}

/// Rescan and mark vanished files missing, after the user confirmed a suspicious
/// vanish (most of the library disappeared at once).
#[tauri::command(async)]
fn scan_confirm_missing<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
) -> CmdResult<()> {
    state.with_session(session, |open| open.start_scan(&app, true))
}

#[tauri::command(async)]
fn scan_cancel(state: State<'_, AppState>, session: Option<u64>) -> CmdResult<()> {
    // Not through the state mutex: Cancel answers even while another command holds it.
    state.cancel_scan(session)
}

/// The running scan's latest progress, or `null` when none runs (or no library is
/// open). Lets the UI catch up after a reload or missed events.
#[tauri::command(async)]
fn scan_status(state: State<'_, AppState>) -> Option<ScanProgress> {
    state.with(|open| Ok(open.scan_status())).ok().flatten()
}

#[tauri::command(async)]
fn items_query(state: State<'_, AppState>, query: ItemQuery) -> CmdResult<ItemPage> {
    // The state mutex only long enough to take a handle (S15).
    let (reader, root) = state.with(|open| Ok((open.read_handle(), open.root.clone())))?;
    let reader = state::lock(&reader);
    // Breadcrumbs come with the rows.
    let mut page = items::items_query(&reader, &query)?;
    thumbs::fill(&reader, &thumbs::cache(&root), &mut page.items);
    reader::fill_progress(&reader, &mut page.items);
    Ok(page)
}

/// The shows of a TV library, with counts and what to watch next.
#[tauri::command(async)]
fn shows_list(state: State<'_, AppState>) -> CmdResult<Vec<dto::Show>> {
    let (reader, roots) = state.with(|open| Ok((open.read_handle(), open.roots.clone())))?;
    let reader = state::lock(&reader);
    thumbs::shows(&reader, &roots)
}

#[tauri::command(async)]
fn item_get<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    uid: String,
) -> CmdResult<Item> {
    let (cloud, handle, root) = state.with(|open| {
        Ok((
            cloud::item_cloud(&app, open, &uid),
            open.read_handle(),
            open.root.clone(),
        ))
    })?;
    // Outside the state mutex (S15).
    let reader = state::lock(&handle);
    let mut item = items::item_get(&reader, &uid)?;
    item.cloud = cloud;
    detail::enrich(&reader, &mut item, &lookups::names_at(&root))?;
    thumbs::fill(
        &reader,
        &thumbs::cache(&root),
        std::iter::once(&mut item.summary),
    );
    reader::fill_progress(&reader, std::iter::once(&mut item.summary));
    item.cover = thumbs::status(&reader, &thumbs::cache(&root), &uid);
    Ok(item)
}

/// Choose which cover an item shows (`auto`, `file` or `online`) from Details.
#[tauri::command(async)]
fn item_set_cover(
    state: State<'_, AppState>,
    session: Option<u64>,
    uid: String,
    choice: String,
) -> CmdResult<()> {
    let choice = archivist_core::CoverChoice::parse(&choice).ok_or("That isn't a cover choice.")?;
    state.with_session(session, |open| {
        open.write(|lib| {
            lib.catalog_mut()
                .item_set_cover_choice(&uid, choice)
                .map_err(review::write_err)
        })
    })
}

#[tauri::command(async)]
fn settings_get(state: State<'_, AppState>) -> CmdResult<LibrarySettings> {
    state.with(|open| Ok(settings::get(&open.config)))
}

#[tauri::command(async)]
fn settings_save<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    settings: LibrarySettings,
) -> CmdResult<LibraryInfo> {
    let info = state.with_session(session, |open| {
        if open.scanning() {
            return Err("Please wait for the scan to finish before changing settings.".into());
        }
        // Applied to the open library in place: no reopen, so nothing to lose on failure.
        let config = open.write(|lib| {
            settings::save(lib, &settings)?;
            Ok(lib.config().clone())
        })?;
        open.config = config;
        open.start_watch(&app);
        Ok(open.info())
    })?;
    app.state::<RecentStore>()
        .update(&info.root, Some(&info.name), None);
    Ok(info)
}

/// Resolve a library-relative path the webview sent to the file on disk, refusing
/// anything that is not a catalogued file inside the open library. An exact catalog
/// lookup; the on-disk spelling is used (it may differ in Unicode normalization).
fn catalogued_path(state: &AppState, path: &str) -> CmdResult<PathBuf> {
    state.with(|open| {
        files::check(path)?;
        let loc = open
            .read()
            .location_get(path)
            .map_err(items::db_err)?
            .filter(|l| l.item_uid.is_some())
            .ok_or(files::REFUSED)?;
        match loc.state.as_str() {
            "missing" => {
                return Err("That file can't be found. It may have been moved or deleted.".into())
            }
            "excluded" => return Err("Your skip rules leave this file out.".into()),
            _ => {}
        }
        files::resolve(&open.roots, &loc.disk_path)
    })
}

/// Open or reveal through the opener plugin (or the test log, see `testing`).
fn open_with<R: Runtime>(app: &AppHandle<R>, abs: PathBuf, reveal: bool) -> CmdResult<()> {
    if let Some(log) = app.try_state::<testing::OpenLog>() {
        log.0.lock().unwrap().push((reveal, abs));
        return Ok(());
    }
    if reveal {
        app.opener()
            .reveal_item_in_dir(abs)
            .map_err(|e| format!("Couldn't show the file ({e})."))
    } else {
        app.opener()
            .open_path(abs.to_string_lossy(), None::<&str>)
            .map_err(|e| format!("Couldn't open the file ({e})."))
    }
}

#[tauri::command(async)]
fn open_path<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    path: String,
) -> CmdResult<()> {
    if !files::openable(&path) {
        return Err(files::NOT_OPENED.into());
    }
    let abs = catalogued_path(&state, &path)?;
    open_with(&app, abs, false)
}

#[tauri::command(async)]
fn reveal_path<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    path: String,
) -> CmdResult<()> {
    let abs = catalogued_path(&state, &path)?;
    open_with(&app, abs, true)
}

/// Open a folder of the library in the file manager: only one that holds catalogued
/// items (the sidebar's Folders).
#[tauri::command(async)]
fn open_folder<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    path: String,
) -> CmdResult<()> {
    let abs = state.with(|open| {
        files::check(&path)?;
        let known = open
            .read()
            .folders()
            .map_err(items::db_err)?
            .iter()
            .any(|f| f.path == path)
            || (open.leftovers.iter())
                .flat_map(|l| l.folders.iter().chain(&l.kept))
                .any(|f| f.path == path);
        if !known {
            return Err("That folder isn't part of this library.".into());
        }
        files::resolve(&open.roots, &path)
    })?;
    if !abs.is_dir() {
        return Err("That folder can't be found. It may have been moved or deleted.".into());
    }
    open_with(&app, abs, false)
}

// ---- Cloud files: download / free up space (design §3) ----------------------------

/// What downloading (or freeing up) the files of `scope` would do, for the confirmation.
#[tauri::command(async)]
fn cloud_plan<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    action: archivist_core::cloud::CloudAction,
    scope: CloudScope,
) -> CmdResult<CloudPlan> {
    state.with(|open| cloud::plan_for(&app, open, action, &scope))
}

/// Download (or free up) the files of `scope` in the background (`cloud://progress`);
/// a rescan follows.
#[tauri::command(async)]
fn cloud_start<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    action: archivist_core::cloud::CloudAction,
    scope: CloudScope,
) -> CmdResult<()> {
    state.with_session(session, |open| cloud::start(&app, open, action, &scope))
}

/// Stop the running request: a download stops after the current piece (that file goes
/// back to online-only); freeing up stops waiting.
#[tauri::command(async)]
fn cloud_cancel(state: State<'_, AppState>, session: Option<u64>) -> CmdResult<()> {
    state.with_session(session, |open| {
        open.cloud.cancel();
        Ok(())
    })
}

/// The running request's latest progress, or `null`.
#[tauri::command(async)]
fn cloud_status(state: State<'_, AppState>) -> Option<CloudProgress> {
    state.with(|open| Ok(open.cloud.status())).ok().flatten()
}

// ---- Reader (design §9.1) -----------------------------------------------------------

/// Open an item in the reader: its pages are then served under the returned token.
#[tauri::command(async)]
fn reader_open(state: State<'_, AppState>, uid: String) -> CmdResult<ReaderBook> {
    reader::open(&state, &uid)
}

/// Open a file of content `hash` at `at` (a search hit or a citation): that file, not
/// the item's preferred one (indexing design §6.4).
#[tauri::command(async)]
fn reader_open_content(
    state: State<'_, AppState>,
    session: Option<u64>,
    hash: String,
    at: dto::ContentAt,
) -> CmdResult<dto::ReaderContent> {
    reader::open_content(&state, session, &hash, at)
}

/// Search inside the books of the open library (indexing design §2.2): pages grouped
/// by book, with the browser's filters; runs outside the state lock.
#[tauri::command(async)]
fn search_inside(
    state: State<'_, AppState>,
    session: Option<u64>,
    query: dto::InsideQuery,
) -> CmdResult<dto::InsideResults> {
    search::search_inside(&state, session, query)
}

/// Where `terms` are on page `page` of an open book (PDFs only).
#[tauri::command(async)]
fn reader_find(
    state: State<'_, AppState>,
    token: String,
    page: u64,
    terms: Vec<String>,
) -> CmdResult<archivist_core::reader::PageFind> {
    reader::find(&state, &token, page, &terms)
}

/// Search an open PDF for `terms` from page `from` up to `until` (the end when null), for
/// a moment at a time (the reader's own find, without the index); call again from `next`
/// until it is None.
#[tauri::command(async)]
fn reader_find_pages(
    state: State<'_, AppState>,
    token: String,
    terms: Vec<String>,
    from: u64,
    until: Option<u64>,
) -> CmdResult<reader::FindPages> {
    reader::find_pages(&state, &token, &terms, from, until)
}

/// The bookmarks (table of contents) of an open PDF, read by the PDF helper; empty for
/// other books (an EPUB's contents come from the book itself in the webview).
#[tauri::command(async)]
fn reader_outline(
    state: State<'_, AppState>,
    token: String,
) -> CmdResult<Vec<archivist_core::reader::OutlineItem>> {
    reader::outline(&state, &token)
}

/// Close a book: its token stops working (a PDF's helper stops).
#[tauri::command(async)]
fn reader_close(state: State<'_, AppState>, token: String) -> CmdResult<()> {
    reader::close(&state, &token)
}

/// Remember where the reader is; reaching the end marks the item read.
#[tauri::command(async)]
fn reader_progress(
    state: State<'_, AppState>,
    token: String,
    position: ReaderPosition,
) -> CmdResult<ReaderState> {
    let update = archivist_core::catalog::ReadingUpdate {
        position: position.position,
        page: position.page,
        pages: position.pages,
        fraction: position.fraction,
        finished: position.finished,
    };
    reader::progress(&state, &token, update)
}

/// Read right to left (manga), remembered for the book's series.
#[tauri::command(async)]
fn reader_set_rtl(state: State<'_, AppState>, token: String, rtl: bool) -> CmdResult<()> {
    reader::set_rtl(&state, &token, rtl)
}

/// Set an item's reading status (`unmarked`, `reading`, `read`) from Details.
#[tauri::command(async)]
fn item_set_reading(
    state: State<'_, AppState>,
    session: Option<u64>,
    uid: String,
    reading: String,
) -> CmdResult<ReaderState> {
    state.with(|open| open.check_session(session))?;
    reader::set_reading(&state, &uid, &reading)
}

/// Set the reading status of several items: `uids`, or a show's episodes (all, or one
/// season's).
#[tauri::command(async)]
fn items_set_reading(
    state: State<'_, AppState>,
    session: Option<u64>,
    uids: Vec<String>,
    show: Option<String>,
    season: Option<String>,
    reading: String,
) -> CmdResult<()> {
    if !archivist_core::catalog::reading::STATUSES.contains(&reading.as_str()) {
        return Err("That isn't a reading status.".into());
    }
    state.with_session(session, |open| {
        let mut uids = uids;
        if let Some(show) = &show {
            uids.extend(
                open.read()
                    .show_episodes(show, season.as_deref())
                    .map_err(items::db_err)?,
            );
        }
        open.reading_set_many(&uids, &reading)
    })
}

// ---- Tags (tag groups = facets) ---------------------------------------------------

#[tauri::command(async)]
fn facets_list(state: State<'_, AppState>) -> CmdResult<Vec<Facet>> {
    state.with(|open| tags::facets_at(&open.read(), &open.config.schema.tag_levels))
}

#[tauri::command(async)]
fn facet_add(state: State<'_, AppState>, session: Option<u64>, label: String) -> CmdResult<Facet> {
    state.with_session(session, |open| {
        open.write(|lib| tags::facet_add(lib, &label))
    })
}

#[tauri::command(async)]
fn facet_rename(
    state: State<'_, AppState>,
    session: Option<u64>,
    id: String,
    label: String,
) -> CmdResult<()> {
    state.with_session(session, |open| {
        open.write(|lib| {
            lib.catalog_mut()
                .facet_rename(&id, &label)
                .map_err(tags::tag_err)
        })
    })
}

#[tauri::command(async)]
fn facet_remove(state: State<'_, AppState>, session: Option<u64>, id: String) -> CmdResult<usize> {
    state.with_session(session, |open| {
        open.write(|lib| lib.facet_remove(&id).map_err(tags::tag_err))
    })
}

#[tauri::command(async)]
fn facet_counts(
    state: State<'_, AppState>,
    query: ItemQuery,
    facet: Option<String>,
    limit: Option<usize>,
) -> CmdResult<Vec<FacetCounts>> {
    let reader = state.with(|open| Ok(open.read_handle()))?;
    let reader = state::lock(&reader);
    tags::facet_counts(&reader, &query, facet.as_deref(), limit)
}

#[tauri::command(async)]
fn tag_values(
    state: State<'_, AppState>,
    facet: String,
    search: Option<String>,
    limit: Option<usize>,
) -> CmdResult<Vec<TagValue>> {
    state.with(|open| tags::tag_values(&open.read(), &facet, search.as_deref(), limit))
}

#[tauri::command(async)]
fn item_tag_add(
    state: State<'_, AppState>,
    session: Option<u64>,
    uid: String,
    facet: String,
    name: String,
) -> CmdResult<ItemTag> {
    state.with_session(session, |open| {
        open.write(|lib| tags::item_tag_add(lib, &uid, &facet, &name))
    })
}

#[tauri::command(async)]
fn item_tag_remove(
    state: State<'_, AppState>,
    session: Option<u64>,
    uid: String,
    id: i64,
) -> CmdResult<()> {
    state.with_session(session, |open| {
        open.write(|lib| {
            lib.catalog_mut()
                .item_tag_remove(&uid, id)
                .map_err(tags::tag_err)
        })
    })
}

// ---- Tagging many items (design §4.2) ------------------------------------------------

/// The library's folders on disk that hold items, with how many items are under each.
#[tauri::command(async)]
fn folders_list(state: State<'_, AppState>) -> CmdResult<Vec<archivist_core::FolderInfo>> {
    state.with(|open| open.read().folders().map_err(tags::tag_err))
}

/// The library's additional folders, and whether each is there now.
#[tauri::command(async)]
fn library_folders(state: State<'_, AppState>) -> CmdResult<Vec<archivist_core::LibraryFolder>> {
    state.with(|open| {
        archivist_core::folders::folders_at(&open.read(), &open.config, &open.roots)
            .map_err(items::db_err)
    })
}

/// Make the picked folder `path` part of the open library and scan it. Returns its name.
#[tauri::command(async)]
fn library_folder_add<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    path: PathBuf,
) -> CmdResult<String> {
    if !state.picked(&path) {
        return Err(NOT_PICKED.into());
    }
    state.with_session(session, |open| {
        let name = open.change_folders(|lib| lib.folder_add(&path).map_err(review::write_err))?;
        open.start_watch(&app);
        open.start_scan(&app, false)?;
        Ok(name)
    })
}

/// Say where the additional folder `name` is on this computer, and scan it.
#[tauri::command(async)]
fn library_folder_locate<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    name: String,
    path: PathBuf,
) -> CmdResult<()> {
    if !state.picked(&path) {
        return Err(NOT_PICKED.into());
    }
    state.with_session(session, |open| {
        open.change_folders(|lib| lib.folder_locate(&name, &path).map_err(review::write_err))?;
        open.start_watch(&app);
        open.start_scan(&app, false)
    })
}

/// Take an additional folder out of the library; its files stay where they are.
#[tauri::command(async)]
fn library_folder_remove<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    name: String,
) -> CmdResult<archivist_core::ForgetReport> {
    state.with_session(session, |open| {
        let report =
            open.change_folders(|lib| lib.folder_remove(&name).map_err(review::write_err))?;
        open.start_watch(&app);
        Ok(report)
    })
}

/// The tags the selected items have, and on how many of them.
#[tauri::command(async)]
fn selection_tags(
    state: State<'_, AppState>,
    uids: Vec<String>,
) -> CmdResult<Vec<archivist_core::SelectionTag>> {
    state.with(|open| open.read().selection_tags(&uids).map_err(tags::tag_err))
}

#[tauri::command(async)]
fn items_tag_add(
    state: State<'_, AppState>,
    session: Option<u64>,
    uids: Vec<String>,
    facet: String,
    name: String,
) -> CmdResult<tags::ItemsTagged> {
    state.with_session(session, |open| {
        open.write(|lib| tags::items_tag_add(lib, &uids, &facet, &name))
    })
}

#[tauri::command(async)]
fn items_tag_remove(
    state: State<'_, AppState>,
    session: Option<u64>,
    uids: Vec<String>,
    id: i64,
) -> CmdResult<usize> {
    state.with_session(session, |open| {
        open.write(|lib| lib.items_tag_remove(&uids, id).map_err(tags::tag_err))
    })
}

/// "Tag by subfolder": what each folder directly in `folder` would be tagged with.
#[tauri::command(async)]
fn subfolder_tags(
    state: State<'_, AppState>,
    folder: String,
    facet: String,
) -> CmdResult<Vec<archivist_core::SubfolderTag>> {
    state.with(|open| {
        let seed = tags::seed_of(&open.config);
        open.read()
            .subfolder_tags(&folder, &facet, &seed)
            .map_err(tags::tag_err)
    })
}

/// Tag everything under each folder; with `keep`, as folder rules.
#[tauri::command(async)]
fn folders_tag(
    state: State<'_, AppState>,
    session: Option<u64>,
    facet: String,
    folders: Vec<archivist_core::FolderTag>,
    keep: bool,
) -> CmdResult<archivist_core::BulkTagReport> {
    state.with_session(session, |open| {
        open.write(|lib| tags::folders_tag(lib, &facet, &folders, keep))
    })
}

#[tauri::command(async)]
fn tag_rules_list(state: State<'_, AppState>) -> CmdResult<Vec<archivist_core::TagRule>> {
    state.with(|open| open.read().tag_rules().map_err(tags::tag_err))
}

#[tauri::command(async)]
fn tag_rule_remove(
    state: State<'_, AppState>,
    session: Option<u64>,
    id: i64,
    keep_tags: bool,
) -> CmdResult<usize> {
    state.with_session(session, |open| {
        open.write(|lib| lib.tag_rule_remove(id, keep_tags).map_err(tags::tag_err))
    })
}

#[tauri::command(async)]
fn tags_remove_source(
    state: State<'_, AppState>,
    session: Option<u64>,
    source: String,
) -> CmdResult<usize> {
    state.with_session(session, |open| {
        open.write(|lib| {
            lib.catalog_mut()
                .tags_remove_source(&source)
                .map_err(tags::tag_err)
        })
    })
}

#[tauri::command(async)]
fn tag_source_counts(state: State<'_, AppState>) -> CmdResult<BTreeMap<String, u64>> {
    state.with(|open| open.read().tag_source_counts().map_err(items::db_err))
}

// ---- Ontology and review ----------------------------------------------------------

#[tauri::command(async)]
fn ontology_tree(state: State<'_, AppState>) -> CmdResult<OntologyTree> {
    state.with(|open| review::ontology_tree(&open.read(), &open.config))
}

#[tauri::command(async)]
fn node_create(
    state: State<'_, AppState>,
    session: Option<u64>,
    r#type: String,
    name: String,
) -> CmdResult<OntologyNode> {
    state.with_session(session, |open| {
        open.write(|lib| review::node_create(lib.catalog_mut(), &r#type, &name))
    })
}

#[tauri::command(async)]
fn node_confirm(state: State<'_, AppState>, session: Option<u64>, id: i64) -> CmdResult<()> {
    state.with_session(session, |open| {
        open.write(|lib| {
            lib.catalog_mut()
                .node_confirm(id)
                .map_err(review::write_err)
        })
    })
}

#[tauri::command(async)]
fn node_rename(
    state: State<'_, AppState>,
    session: Option<u64>,
    id: i64,
    name: String,
) -> CmdResult<()> {
    state.with_session(session, |open| {
        open.write(|lib| review::node_rename(lib.catalog_mut(), id, &name))
    })
}

#[tauri::command(async)]
fn node_merge(
    state: State<'_, AppState>,
    session: Option<u64>,
    id: i64,
    into_id: i64,
) -> CmdResult<()> {
    state.with_session(session, |open| {
        open.write(|lib| review::node_merge(lib.catalog_mut(), id, into_id))
    })
}

#[tauri::command(async)]
fn node_reject(state: State<'_, AppState>, session: Option<u64>, id: i64) -> CmdResult<()> {
    state.with_session(session, |open| {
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
    state.with(|open| {
        let mut proposals = review::proposals_list(&open.read(), &lookups::names_at(&open.root))?;
        thumbs::fill(
            &open.read(),
            &thumbs::cache(&open.root),
            proposals.items.iter_mut().map(|p| &mut p.item),
        );
        Ok(proposals)
    })
}

/// Returns how many items were placed. `teach` (with `place`): extracted values the
/// user asked to always file under the chosen place ("Always file … under …", C6);
/// without it a correction applies to these items only.
#[tauri::command(async)]
fn proposal_accept<R: Runtime>(
    app: AppHandle<R>,

    state: State<'_, AppState>,
    session: Option<u64>,
    ids: Vec<i64>,
    place: Option<Vec<i64>>,
    teach: Option<Vec<String>>,
) -> CmdResult<usize> {
    let teach = teach.unwrap_or_default();
    state.with_session(session, |open| {
        open.place(&app, |lib| {
            let placed =
                review::proposal_accept(lib.catalog_mut(), &ids, place.as_deref(), &teach)?;
            Ok((placed, placed > 0))
        })
    })
}

/// Place an item under a path of names (outermost first), creating the places that
/// do not exist yet. Returns the place's values.
#[tauri::command(async)]
fn item_assign_path<R: Runtime>(
    app: AppHandle<R>,

    state: State<'_, AppState>,
    session: Option<u64>,
    uid: String,
    names: Vec<String>,
    teach: Option<Vec<String>>,
) -> CmdResult<Vec<i64>> {
    let teach = teach.unwrap_or_default();
    state.with_session(session, |open| {
        open.place(&app, |lib| {
            review::item_assign_path(lib, &uid, &names, &teach).map(|place| (place, true))
        })
    })
}

/// Decide on a late file of a decided item (`Proposals.attachments`): `keep` leaves
/// an added file in its item or joins an offered one; otherwise the file becomes (or
/// stays) an item of its own. Returns the uid of the item it belongs to afterwards.
#[tauri::command(async)]
fn attachment_decide<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    hash: String,
    keep: bool,
) -> CmdResult<String> {
    state.with(|open| {
        open.place(&app, |lib| {
            let uid = review::attachment_decide(lib.catalog_mut(), &hash, keep)?;
            Ok((uid, true))
        })
    })
}

/// "Remove from library": forget the missing files of items `uids` (of every item with
/// one when `None`, "Remove all" on the Missing list) and delete the items left without
/// a file. Files on disk are never touched.
#[tauri::command(async)]
fn items_forget_missing(
    state: State<'_, AppState>,
    session: Option<u64>,
    uids: Option<Vec<String>>,
) -> CmdResult<archivist_core::ForgetReport> {
    state.with_session(session, |open| {
        open.write(|lib| {
            let uids: Option<Vec<&str>> = uids
                .as_ref()
                .map(|u| u.iter().map(String::as_str).collect());
            lib.forget_missing(uids.as_deref())
                .map_err(review::write_err)
        })
    })
}

/// Take back placements that were not organized yet (the toast's "Undo"); the items get a
/// suggestion again.
#[tauri::command(async)]
fn items_unplace(
    state: State<'_, AppState>,
    session: Option<u64>,
    uids: Vec<String>,
) -> CmdResult<()> {
    let uids: Vec<&str> = uids.iter().map(String::as_str).collect();
    state.with_session(session, |open| {
        open.write(|lib| lib.items_unplace(&uids).map_err(review::write_err))
    })
}

/// Accept every complete suggestion at or above `min_confidence` (default: the core's
/// "sure" threshold; incomplete ones, missing a level, never). Returns how many were
/// accepted.
#[tauri::command(async)]
fn proposal_accept_all<R: Runtime>(
    app: AppHandle<R>,

    state: State<'_, AppState>,
    session: Option<u64>,
    min_confidence: Option<f64>,
) -> CmdResult<usize> {
    let min = min_confidence.unwrap_or(archivist_core::HIGH_CONFIDENCE);
    state.with_session(session, |open| {
        open.place(&app, |lib| {
            let accepted = lib
                .catalog_mut()
                .accept_all(min)
                .map_err(review::write_err)?;
            Ok((accepted, accepted > 0))
        })
    })
}

/// Returns how many items went back to Unsorted.
#[tauri::command(async)]
fn proposal_reject(
    state: State<'_, AppState>,
    session: Option<u64>,
    ids: Vec<i64>,
) -> CmdResult<usize> {
    state.with_session(session, |open| {
        open.write(|lib| review::proposal_reject(lib.catalog_mut(), &ids))
    })
}

// ---- Organize ---------------------------------------------------------------------

/// Build the filing plan and remember it for `plan_apply`.
#[tauri::command(async)]
fn plan_build(state: State<'_, AppState>, session: Option<u64>) -> CmdResult<PlanPreview> {
    state.with_session(session, |open| {
        if open.scanning() {
            return Err(state::SCANNING_ORGANIZE.into());
        }
        if !open.pending().is_empty() {
            return Err(organize::INTERRUPTED.into());
        }
        // Suggesting again may match more items: the preview shows them.
        open.settle()?;
        let plan =
            open.with_library(|lib| lib.plan(&PlanScope::All).map_err(organize::filing_err))?;
        let preview = organize::preview(&open.read(), &plan)?;
        open.plan = Some(plan);
        Ok(preview)
    })
}

/// Run one Organize operation outside the state mutex, with progress events, and
/// turn its report into a `FilingResult`.
fn run_filing<R: Runtime, T>(
    app: &AppHandle<R>,
    state: &AppState,
    session: Option<u64>,
    id: &str,
    phase: &'static str,
    start: impl FnOnce(&mut OpenLibrary) -> CmdResult<T>,
    op: impl FnOnce(
        &mut Library,
        &Progress<R>,
        &std::sync::atomic::AtomicBool,
        T,
    ) -> archivist_core::Result<archivist_core::FilingReport>,
) -> CmdResult<FilingResult> {
    let (run, input, session) = state.with_session(session, |open| {
        let input = start(open)?;
        Ok((open.begin_filing()?, input, open.session))
    })?;
    let progress = Progress::new(app, session, id, phase);
    let outcome = run.run(|lib, cancel| {
        let report = op(lib, &progress, cancel, input).map_err(organize::filing_err)?;
        let history = lib.history_list().map_err(organize::filing_err)?;
        organize::result(&report, &history)
    });
    drop(run);
    progress.finish(&outcome);
    // A scan held back on open (interrupted journal) can start now.
    let _ = state.with(|open| open.start_deferred_scan(app));
    outcome
}

fn sink<R: Runtime>(p: &Progress<R>) -> impl archivist_core::FilingSink + '_ {
    move |u: archivist_core::FilingProgress| p.update(u)
}

/// Apply the previewed plan without the `exclude`d items. Resolves when finished.
#[tauri::command(async)]
fn plan_apply<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    plan_id: String,
    exclude: Vec<String>,
) -> CmdResult<FilingResult> {
    run_filing(
        &app,
        &state,
        session,
        &plan_id,
        "applying",
        |open| {
            if open.scanning() {
                return Err(state::SCANNING_ORGANIZE.into());
            }
            let p = open
                .plan
                .as_ref()
                .filter(|p| p.id == plan_id)
                .ok_or(organize::STALE)?;
            Ok(p.without_items(&exclude))
        },
        |lib, progress, cancel, plan| lib.apply(&plan, &sink(progress), cancel),
    )
}

/// Undo an applied plan. Resolves when finished.
#[tauri::command(async)]
fn plan_undo<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    history_id: String,
) -> CmdResult<FilingResult> {
    run_filing(
        &app,
        &state,
        session,
        &history_id,
        "undoing",
        |_| Ok(()),
        |lib, p, cancel, ()| lib.undo(&history_id, &sink(p), cancel),
    )
}

/// Stop the running apply/undo after the current file; it can be finished or put back.
#[tauri::command(async)]
fn plan_cancel(state: State<'_, AppState>, session: Option<u64>) -> CmdResult<()> {
    state.with_session(session, |open| {
        open.cancel_filing();
        Ok(())
    })
}

/// Applied plans, newest first (interrupted ones included).
#[tauri::command(async)]
fn history_list(state: State<'_, AppState>) -> CmdResult<Vec<HistoryEntry>> {
    state.with(|open| Ok(open.history().iter().map(organize::history_entry).collect()))
}

/// Interrupted runs to offer for finishing or putting back (on open, §8 step 5).
#[tauri::command(async)]
fn journal_pending(state: State<'_, AppState>) -> CmdResult<Vec<HistoryEntry>> {
    state.with(|open| Ok(open.pending().iter().map(organize::history_entry).collect()))
}

/// Finish an interrupted run.
#[tauri::command(async)]
fn journal_resume<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    id: String,
) -> CmdResult<FilingResult> {
    run_filing(
        &app,
        &state,
        session,
        &id,
        "resuming",
        |_| Ok(()),
        |lib, p, cancel, ()| lib.journal_resume(&id, &sink(p), cancel),
    )
}

/// Take over an interrupted run that another computer (or an older version) started,
/// after the user confirmed it: `journal_resume` and `journal_rollback` then accept it.
#[tauri::command(async)]
fn journal_adopt(state: State<'_, AppState>, session: Option<u64>, id: String) -> CmdResult<()> {
    state.with_session(session, |open| {
        open.write(|lib| lib.journal_adopt(&id).map_err(organize::filing_err))
    })
}

/// Copies of Organize records under another name (a sync service's conflict copies):
/// ignored, but worth a quiet word. Empty while the library is busy.
#[tauri::command(async)]
fn journal_strays(state: State<'_, AppState>) -> CmdResult<Vec<String>> {
    state.with(|open| Ok(open.journal_strays()))
}

// ---- Folders Organize left behind (design §8, "Leftovers") ------------------------

/// Find the folders Organize left behind, and remember them for `leftovers_clean`.
#[tauri::command(async)]
fn leftovers_find(state: State<'_, AppState>, session: Option<u64>) -> CmdResult<dto::Leftovers> {
    state.with_session(session, |open| {
        let found = open.with_library(|lib| lib.leftovers().map_err(organize::leftovers_err))?;
        let out = dto::Leftovers {
            folders: found.folders.iter().map(Into::into).collect(),
            kept: found.kept.iter().map(Into::into).collect(),
        };
        open.leftovers = Some(found);
        Ok(out)
    })
}

/// Move `folders` of the last `leftovers_find`, and single `files` of its kept folders, to
/// the Recycle Bin. Runs like an Organize: outside the state mutex, with scans and other
/// changes held off; `plan_cancel` stops it after the folder it is at.
#[tauri::command(async)]
fn leftovers_clean<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    folders: Vec<String>,
    files: Vec<String>,
) -> CmdResult<dto::LeftoversReport> {
    let (run, seen) = state.with_session(session, |open| {
        let seen = open.leftovers.clone().ok_or(organize::STALE)?;
        Ok((open.begin_filing()?, seen))
    })?;
    let report: dto::LeftoversReport = run.run(|lib, cancel| {
        let progress = |done, total| {
            let _ = tauri::Emitter::emit(
                &app,
                "leftovers://progress",
                dto::LeftoversProgress { done, total },
            );
        };
        lib.leftovers_clean(&seen, &folders, &files, &progress, cancel)
            .map(Into::into)
            .map_err(organize::leftovers_err)
    })?;
    if report.files > 0 {
        // The catalog may know them.
        let _ = state.with_session(session, |open| open.start_scan_as(&app, false, true));
    }
    Ok(report)
}

/// Show a file of the last `leftovers_find`.
#[tauri::command(async)]
fn leftovers_preview(
    state: State<'_, AppState>,
    session: Option<u64>,
    path: String,
) -> CmdResult<archivist_core::leftovers::Preview> {
    state.with_session(session, |open| {
        let seen = open
            .leftovers
            .iter()
            .flat_map(|l| l.folders.iter().chain(&l.kept));
        let known = seen
            .filter_map(|f| Some((f, path.strip_prefix(&f.path)?.strip_prefix('/')?)))
            .any(|(folder, below)| folder.files.iter().any(|x| x.path == below));
        if !known {
            return Err(organize::STALE.into());
        }
        open.with_library(|lib| Ok(lib.leftovers_preview(&path)))
    })
}

/// Put back what an interrupted run did.
#[tauri::command(async)]
fn journal_rollback<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    id: String,
) -> CmdResult<FilingResult> {
    run_filing(
        &app,
        &state,
        session,
        &id,
        "rolling-back",
        |_| Ok(()),
        |lib, p, cancel, ()| lib.journal_rollback(&id, &sink(p), cancel),
    )
}

// ---- Look-ups (tag providers, design §7) ------------------------------------------

/// The library's look-ups with this computer's consent status.
#[tauri::command(async)]
fn providers_list<R: Runtime>(app: AppHandle<R>, state: State<'_, AppState>) -> CmdResult<Lookups> {
    state.with(|open| open.lookups_list(&app))
}

/// Allow a look-up on this computer for the definition the user was shown
/// (`configHash`); refused when it changed meanwhile.
///
/// Review P4: the page cannot grant this by itself. The user confirms in a native
/// dialog whose text is built here from the definition as it is now; the page only
/// names which look-up. Cancelling leaves it as it was (the list comes back
/// unchanged). The dialog is shown without holding the app state.
#[tauri::command(async)]
fn provider_allow<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    id: String,
    config_hash: String,
) -> CmdResult<Lookups> {
    let (root, library_id) = state.with_session(session, |open| {
        Ok((open.root.clone(), open.config.id.clone()))
    })?;
    let lib = lookups::Lib {
        root: &root,
        id: &library_id,
    };
    let prompt = lookups::allow_prompt(&app, lib, &id, &config_hash)?;
    let yes = lookups::confirm(&app, &prompt);
    state.with_session(session, |open| {
        if open.root != root || open.config.id != library_id {
            return Err("Another library was opened meanwhile. Nothing was allowed.".into());
        }
        if !yes {
            return open.lookups_list(&app);
        }
        open.lookups_change(&app, |lib| {
            lookups::allow(&app, lib, &id, &prompt.config_hash)
        })
        .map(|(_, list)| list)
    })
}

/// Stop allowing a look-up on this computer.
#[tauri::command(async)]
fn provider_revoke<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    id: String,
) -> CmdResult<Lookups> {
    state.with_session(session, |open| {
        open.lookups_change(&app, |lib| lookups::revoke(&app, lib, &id))
            .map(|(_, list)| list)
    })
}

/// Save an API key for a look-up's address (`keyFor` as shown) in the system keychain.
#[tauri::command(async)]
fn provider_set_key<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    id: String,
    key_for: String,
    key: String,
) -> CmdResult<Lookups> {
    state.with_session(session, |open| {
        open.lookups_change(&app, |lib| lookups::set_key(&app, lib, &id, &key_for, &key))
            .map(|(_, list)| list)
    })
}

/// Save a Metron user name and password (for `keyFor` as shown) in the system keychain.
#[tauri::command(async)]
fn provider_set_login<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    id: String,
    key_for: String,
    user: String,
    password: String,
) -> CmdResult<Lookups> {
    state.with_session(session, |open| {
        open.lookups_change(&app, |lib| {
            lookups::set_login(&app, lib, &id, &key_for, &user, &password)
        })
        .map(|(_, list)| list)
    })
}

/// Open one of the look-up services' sign-up pages in the system browser (by name, never
/// a URL from the webview).
#[tauri::command(async)]
fn open_service_page<R: Runtime>(app: AppHandle<R>, page: String) -> CmdResult<()> {
    let url = lookups::service_page(&page)?;
    if let Some(log) = app.try_state::<testing::OpenLog>() {
        log.0.lock().unwrap().push((false, PathBuf::from(url)));
        return Ok(());
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| format!("Couldn't open the page ({e})."))
}

/// Remove a saved key or login.
#[tauri::command(async)]
fn provider_clear_key<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    id: String,
    key_for: String,
) -> CmdResult<Lookups> {
    state.with_session(session, |open| {
        open.lookups_change(&app, |lib| lookups::clear_key(&app, lib, &id, &key_for))
            .map(|(_, list)| list)
    })
}

/// Add an AI model or a built-in look-up to `library.toml` (not allowed yet).
#[tauri::command(async)]
fn provider_add<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    draft: LookupDraft,
) -> CmdResult<LookupAdded> {
    state.with_session(session, |open| {
        open.lookups_change(&app, |lib| lookups::add(lib, &draft))
            .map(|(id, list)| LookupAdded { id, list })
    })
}

/// The models of an AI service, for the "Add an AI model" dialog.
#[tauri::command(async)]
fn provider_models<R: Runtime>(
    app: AppHandle<R>,
    service: String,
    key: String,
) -> CmdResult<Vec<AiModel>> {
    lookups::models(&app, &service, &key)
}

/// Remove a look-up from `library.toml` (and its permission on this computer).
#[tauri::command(async)]
fn provider_remove<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    id: String,
) -> CmdResult<Lookups> {
    state.with_session(session, |open| {
        open.lookups_change(&app, |lib| lookups::remove(&app, lib, &id))
            .map(|(_, list)| list)
    })
}

/// `[providers] auto`: ask the allowed look-ups after each scan.
#[tauri::command(async)]
fn providers_set_auto<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    auto: bool,
) -> CmdResult<Lookups> {
    state.with_session(session, |open| {
        open.lookups_change(&app, |lib| lookups::set_auto(&app, lib, auto))
            .map(|(_, list)| list)
    })
}

/// Ask the allowed look-ups about `scope` in the background (`providers://progress`).
#[tauri::command(async)]
fn providers_run<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    session: Option<u64>,
    scope: archivist_core::ProviderScope,
) -> CmdResult<()> {
    if matches!(&scope, archivist_core::ProviderScope::Items(uids) if uids.is_empty()) {
        return Err("Please choose at least one item first.".into());
    }
    state.with_session(session, |open| open.start_lookups(&app, scope))
}

/// Stop the running look-up after the current file.
#[tauri::command(async)]
fn providers_cancel(state: State<'_, AppState>, session: Option<u64>) -> CmdResult<()> {
    state.with_session(session, |open| {
        open.lookups().cancel();
        Ok(())
    })
}

/// The running look-up's latest progress, or `null`.
#[tauri::command(async)]
fn providers_status(state: State<'_, AppState>) -> Option<LookupProgress> {
    state
        .with(|open| Ok(open.lookups().status()))
        .ok()
        .flatten()
}

/// Commands and state, shared by the app and the IPC tests.
fn with_commands<R: Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    reader::register(thumbs::register(builder))
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            core_version,
            presets,
            library_create,
            library_open,
            library_restore_backup,
            library_new_catalog,
            library_close,
            library_delete,
            library_recent,
            library_recent_remove,
            library_stats,
            folder_pick,
            library_folders,
            library_folder_add,
            library_folder_locate,
            library_folder_remove,
            scan_start,
            scan_confirm_missing,
            scan_cancel,
            scan_status,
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
            proposal_accept_all,
            proposal_reject,
            item_assign_path,
            items_unplace,
            items_forget_missing,
            assistant::assistant_status,
            assistant::assistant_clients,
            assistant::assistant_connect,
            assistant::assistant_allow,
            assistant::assistant_reset,
            menu::menu_set_recent_documents,
            attachment_decide,
            facets_list,
            facet_add,
            facet_rename,
            facet_remove,
            facet_counts,
            tag_values,
            item_tag_add,
            item_tag_remove,
            tags_remove_source,
            tag_source_counts,
            folders_list,
            open_folder,
            selection_tags,
            items_tag_add,
            items_tag_remove,
            subfolder_tags,
            folders_tag,
            tag_rules_list,
            tag_rule_remove,
            plan_build,
            plan_apply,
            plan_undo,
            plan_cancel,
            history_list,
            journal_pending,
            journal_resume,
            journal_rollback,
            journal_adopt,
            journal_strays,
            leftovers_find,
            leftovers_clean,
            leftovers_preview,
            settings_get,
            settings_save,
            backups_list,
            backup_restore,
            open_path,
            reveal_path,
            cloud_plan,
            cloud_start,
            cloud_cancel,
            cloud_status,
            reader_open,
            reader_open_content,
            search_inside,
            reader_find,
            reader_find_pages,
            reader_outline,
            reader_close,
            reader_progress,
            reader_set_rtl,
            item_set_reading,
            items_set_reading,
            shows_list,
            folder_guess,
            item_set_cover,
            smoke::dev_log,
            providers_list,
            provider_allow,
            provider_revoke,
            provider_set_key,
            provider_clear_key,
            provider_set_login,
            open_service_page,
            provider_add,
            provider_models,
            provider_remove,
            providers_set_auto,
            providers_run,
            providers_cancel,
            providers_status,
            indexing::index_overview,
            indexing::index_set_enabled,
            indexing::index_dismiss_prompt,
            indexing::index_pause,
            indexing::index_status,
            indexing::index_purge_unused,
            indexing::indexes_list,
            indexing::indexes_delete,
            indexing::index_for_root,
            indexing::index_delete_for_root,
            updates::updater_enabled,
            updates::app_prepare_update,
            updates::app_restart,
        ])
}

/// `archivist-app mcp [library]`: the assistant's MCP server (design §7.5), started by
/// an MCP client; every recent library, or just the one folder given. Returns the exit
/// code, or `None` when not started that way.
pub fn run_mcp_if_asked() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != "mcp" {
        return None;
    }
    let root = args.next().map(std::path::PathBuf::from);
    Some(assistant::serve_mcp(root))
}

pub fn run() {
    let builder = tauri::Builder::default()
        // First, so a second launch hands over before anything else starts: it brings
        // the running window to the front and exits.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(
            tauri::plugin::Builder::<tauri::Wry, ()>::new("navigation-guard")
                .on_navigation(|_webview, url| navigation_allowed(url))
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .setup(|app| {
            updates::init(app)?;
            thumbs::init_renderer(app.handle());
            // Search indexes of libraries not opened for 90 days go (§4.6).
            indexing::forget_old_indexes();
            smoke::start(app.handle());
            assistant::start(app.handle());
            app.manage(RecentStore::user());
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
            // Stop a running scan or organize cleanly and release the library lock, but
            // never linger for long without a window. An interrupted organize is
            // offered for finishing next time.
            app.state::<AppState>().shutdown(Duration::from_secs(5));
        }
    });
}

/// Hooks for the IPC integration tests (`tests/ipc.rs`); not an API.
#[doc(hidden)]
pub mod testing {
    pub use crate::cloud::PROGRESS_EVENT as CLOUD_EVENT;
    pub use crate::indexing::PROGRESS_EVENT as INDEX_EVENT;
    pub use crate::lookups::PROGRESS_EVENT as PROVIDERS_EVENT;
    pub use crate::organize::PLAN_EVENT;
    pub use crate::recent::RecentStore;
    pub use crate::resort::SUGGESTED_EVENT;
    pub use crate::state::{open_error, SCAN_EVENT, TAKEN_OVER_EVENT};
    pub use crate::thumbs::{PROGRESS_EVENT as THUMBS_PROGRESS, READY_EVENT as THUMBS_READY};
    pub use crate::watch::CHANGED_EVENT;
    use std::{path::PathBuf, sync::Mutex};

    pub fn with_commands<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
        crate::with_commands(builder)
    }

    /// When managed, `open_path` / `reveal_path` record `(reveal, path)` here instead
    /// of opening anything (`open_service_page` records `(false, url)`).
    #[derive(Default)]
    pub struct OpenLog(pub Mutex<Vec<(bool, PathBuf)>>);

    /// Treat `path` as picked in the folder dialog.
    pub fn allow<R: tauri::Runtime>(app: &tauri::App<R>, path: PathBuf) {
        use tauri::Manager;
        app.state::<crate::state::AppState>().allow(path);
    }

    /// Use these approval and key stores for look-ups (never this user's own).
    pub fn provider_env<R: tauri::Runtime>(app: &tauri::App<R>, env: archivist_core::ProviderEnv) {
        use tauri::Manager;
        app.manage(crate::lookups::TestEnv(env));
        app.manage(crate::lookups::TestConfirm::default());
    }

    /// The answer the (stand-in for the) native "Allow … on this computer?" dialog
    /// gives from now on (default: Cancel). Needs [`provider_env`].
    pub fn confirm_lookups<R: tauri::Runtime>(app: &tauri::App<R>, answer: bool) {
        use tauri::Manager;
        app.state::<crate::lookups::TestConfirm>()
            .answer
            .store(answer, std::sync::atomic::Ordering::Release);
    }

    /// The prompts the native dialog would have shown, oldest first.
    pub fn confirm_prompts<R: tauri::Runtime>(app: &tauri::App<R>) -> Vec<String> {
        use tauri::Manager;
        app.state::<crate::lookups::TestConfirm>()
            .shown
            .lock()
            .unwrap()
            .clone()
    }

    /// Answer a request on the cover scheme (`archivist-thumb`): `(status, content type, body)`.
    pub fn thumb_get<R: tauri::Runtime>(app: &tauri::App<R>, uri: &str) -> (u16, String, Vec<u8>) {
        let request = tauri::http::Request::builder()
            .uri(uri)
            .body(Vec::new())
            .unwrap();
        let response = crate::thumbs::respond(app.handle(), &request);
        let mime = response
            .headers()
            .get(tauri::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        (response.status().as_u16(), mime, response.into_body())
    }

    /// Check the open library's stamp now instead of at the next heartbeat.
    pub fn heartbeat_now<R: tauri::Runtime>(app: &tauri::App<R>) {
        use tauri::Manager;
        let _ = app.state::<crate::state::AppState>().with(|open| {
            open.heartbeat_now();
            Ok(())
        });
    }

    /// Whether the window may show `url` (the navigation guard).
    pub fn navigation_allowed(url: &str) -> bool {
        crate::navigation_allowed(&url.parse().unwrap())
    }

    /// Answer a request on the reader's page scheme (`archivist-page`) as the webview
    /// would make it: `(status, content type, body)`.
    pub fn reader_get<R: tauri::Runtime>(app: &tauri::App<R>, uri: &str) -> (u16, String, Vec<u8>) {
        let request = tauri::http::Request::builder()
            .uri(uri)
            .body(Vec::new())
            .unwrap();
        let response = crate::reader::respond(app.handle(), &request);
        let mime = response
            .headers()
            .get(tauri::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        (response.status().as_u16(), mime, response.into_body())
    }

    /// Use this cloud client (a fake) and timing for downloads and freeing up space.
    pub fn cloud_backend<R: tauri::Runtime>(
        app: &tauri::App<R>,
        backend: std::sync::Arc<dyn archivist_core::cloud::CloudBackend>,
        options: archivist_core::cloud::CloudOptions,
    ) {
        use tauri::Manager;
        app.manage(crate::cloud::Override { backend, options });
    }

    /// Hold the state mutex for `time`, as a slow command would (e.g. one waiting for
    /// the query connection).
    pub fn hold_state<R: tauri::Runtime>(app: &tauri::AppHandle<R>, time: std::time::Duration) {
        use tauri::Manager;
        let _ = app.state::<crate::state::AppState>().with(|_| {
            std::thread::sleep(time);
            Ok(())
        });
    }

    /// While set, scans wait before they start (so tests can act on a running scan).
    pub fn hold_scans(hold: bool) {
        crate::state::HOLD_SCANS.store(hold, std::sync::atomic::Ordering::Release);
    }
}
