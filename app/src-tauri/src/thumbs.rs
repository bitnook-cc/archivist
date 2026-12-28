//! Cover thumbnails (design §3, M6).
//!
//! Item rows carry the absolute path of their cached thumbnail when there is one
//! (`ItemSummary.thumb` / `thumbLarge`); the webview turns it into an asset URL
//! (`convertFileSrc`). Only lookups happen on the command path: rendering is done by a
//! background [`ThumbWorker`] that runs `Thumbs::generate_all` off the library lock,
//! after each scan + analysis (and on open when the first scan is held back). As covers
//! appear it emits `thumbs://ready` with batches of items, so the grid swaps them in,
//! and `thumbs://progress`.

use crate::dto::{ItemSummary, ThumbReady, ThumbsProgress, ThumbsReady};
use crate::items::db_err;
use archivist_core::{
    thumbs::{Cached, ThumbProgress},
    Catalog, ContentHash, CoverChoice, CoverKind, CoverStatus, ItemFilter, Library, RenderConfig,
    ThumbSize, ThumbSource, Thumbs,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Runtime};

pub const READY_EVENT: &str = "thumbs://ready";
pub const PROGRESS_EVENT: &str = "thumbs://progress";
/// Ready batches and progress go out at most this often.
const EMIT_EVERY: Duration = Duration::from_millis(250);
/// A ready batch is sent early once it holds this many items.
const BATCH: usize = 48;

/// The PDF page renderer, found once at start-up ([`init_renderer`]).
static RENDERER: OnceLock<Option<RenderConfig>> = OnceLock::new();

/// Find the page renderer: the `archivist-render` sidecar next to the app's executable
/// and the PDFium library among the bundle's resources (Windows: `pdfium/pdfium.dll`;
/// macOS: `Contents/Frameworks/libpdfium.dylib`). `ARCHIVIST_RENDER_HELPER` and
/// `ARCHIVIST_PDFIUM` override both; in debug builds the library is also looked for
/// where `scripts/fetch-pdfium.sh` puts it. When either is missing, PDFs get no cover,
/// details or text excerpt: never an error.
pub fn init_renderer<R: Runtime>(app: &AppHandle<R>) {
    let _ = RENDERER.set(find_renderer(app));
}

fn find_renderer<R: Runtime>(app: &AppHandle<R>) -> Option<RenderConfig> {
    use archivist_core::thumbs::render::{helper_file_name, PDFIUM_LIBRARY};
    use tauri::Manager;
    if let Some(config) = RenderConfig::from_env().filter(RenderConfig::is_available) {
        return Some(config);
    }
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_owned();
    let helper = exe_dir.join(helper_file_name());
    let mut libraries = Vec::new();
    if let Ok(resources) = app.path().resource_dir() {
        libraries.push(resources.join("pdfium").join(PDFIUM_LIBRARY));
    }
    libraries.push(exe_dir.join("../Frameworks").join(PDFIUM_LIBRARY));
    if cfg!(debug_assertions) {
        libraries.push(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("resources/pdfium")
                .join(PDFIUM_LIBRARY),
        );
    }
    let found = RenderConfig::find(libraries.into_iter().map(|lib| (helper.clone(), lib)));
    match &found {
        Some(config) => eprintln!(
            "archivist: PDF pages are drawn by {} with {}",
            config.helper().display(),
            config.pdfium().display()
        ),
        None => eprintln!("archivist: no PDF page renderer; PDFs get no covers or details"),
    }
    found
}

/// The page renderer found at start-up, if any.
pub fn renderer() -> Option<RenderConfig> {
    RENDERER.get().cloned().flatten()
}

/// The thumbnail cache of the library at `root`.
pub fn cache(root: &Path) -> Thumbs {
    let root = std::path::absolute(root).unwrap_or_else(|_| root.to_owned());
    Thumbs::new(&root.join(archivist_core::META_DIR))
}

fn hit(thumbs: &Thumbs, hash: &ContentHash, size: ThumbSize) -> Option<PathBuf> {
    match thumbs.lookup(hash, size) {
        Cached::Hit(path) => Some(path),
        _ => None,
    }
}

fn text(path: PathBuf) -> String {
    path.to_string_lossy().into_owned()
}

/// Fill `thumb` / `thumbLarge` of item rows from the cache (lookups only): the cover
/// each item shows, its file's own or an online one (`CoverChoice`).
pub fn fill<'a>(
    reader: &Catalog,
    thumbs: &Thumbs,
    rows: impl IntoIterator<Item = &'a mut ItemSummary>,
) {
    let mut rows: Vec<&mut ItemSummary> = rows.into_iter().collect();
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    // Covers are a nicety: a catalog hiccup leaves the generated ones.
    let Ok(picks) = reader.cover_picks(&ids) else {
        return;
    };
    let by_id: HashMap<i64, (ContentHash, CoverChoice)> = picks
        .into_iter()
        .map(|(id, hash, choice)| (id, (hash, choice)))
        .collect();
    for row in rows.iter_mut() {
        if let Some((hash, choice)) = by_id.get(&row.id) {
            let small = thumbs.cover(hash, ThumbSize::Small, *choice);
            // The large one from the same source.
            let large = small.as_ref().and_then(|(_, kind)| match kind {
                CoverKind::File => hit(thumbs, hash, ThumbSize::Large),
                CoverKind::Online => thumbs.lookup_online(hash, ThumbSize::Large),
            });
            row.thumb = small.map(|(path, _)| text(path));
            row.thumb_large = large.map(text);
        }
    }
}

/// A show's poster file and the hash its thumbnail is cached under.
fn poster(
    roots: &archivist_core::Roots,
    show: &archivist_core::catalog::shows::ShowInfo,
) -> Option<(ContentHash, PathBuf)> {
    archivist_core::catalog::shows::poster(show, &|folder| roots.abs(folder).unwrap_or_default())
}

/// The shows of a TV library with their posters from the cache; a show without one gets
/// its first episode's cover.
pub fn shows(
    reader: &Catalog,
    roots: &archivist_core::Roots,
) -> Result<Vec<crate::dto::Show>, String> {
    let thumbs = cache(roots.main());
    let shows = reader.shows().map_err(db_err)?;
    let ids: Vec<i64> = shows
        .iter()
        .flat_map(|s| [Some(s.cover_id), s.next.as_ref().map(|n| n.id)])
        .flatten()
        .collect();
    let covers: HashMap<i64, String> = reader
        .cover_picks(&ids)
        .map_err(db_err)?
        .into_iter()
        .filter_map(|(id, hash, choice)| {
            let (path, _) = thumbs.cover(&hash, ThumbSize::Small, choice)?;
            Some((id, text(path)))
        })
        .collect();
    Ok(shows
        .into_iter()
        .map(|info| crate::dto::Show {
            thumb: poster(roots, &info)
                .and_then(|(hash, _)| hit(&thumbs, &hash, ThumbSize::Small))
                .map(text)
                .or_else(|| covers.get(&info.cover_id).cloned()),
            next_thumb: info.next.as_ref().and_then(|n| covers.get(&n.id).cloned()),
            info,
        })
        .collect())
}

/// An item's cover status for Details (`None`: no file here, or a catalog hiccup).
pub fn status(reader: &Catalog, thumbs: &Thumbs, uid: &str) -> Option<CoverStatus> {
    let choice = reader.item_cover_choice(uid).ok()?;
    let hash = reader.item_cover_hash(uid).ok()??;
    Some(thumbs.status(&hash, choice))
}

/// What the worker renders: where to read each cover, and which items it stands for.
pub struct ThumbJob {
    /// Shows' own posters are among `sources`.
    posters: bool,
    thumbs: Thumbs,
    sources: Vec<ThumbSource>,
    uids: HashMap<ContentHash, Vec<String>>,
}

impl ThumbJob {
    /// Collect the covers of every item (needs the library, briefly).
    pub fn collect(library: &Library) -> Result<ThumbJob, String> {
        let catalog = library.catalog();
        let covers = catalog.cover_hashes_all().map_err(db_err)?;
        let uid_of: HashMap<i64, String> =
            crate::items::collect_all(catalog, &ItemFilter::default())?
                .into_iter()
                .map(|s| (s.id, s.uid))
                .collect();
        let mut uids: HashMap<ContentHash, Vec<String>> = HashMap::new();
        for (id, hash) in &covers {
            if let Some(uid) = uid_of.get(id) {
                uids.entry(*hash).or_default().push(uid.clone());
            }
        }
        let hashes: Vec<ContentHash> = uids.keys().copied().collect();
        // Keep the grid's order (title), so the covers on screen tend to come first.
        let order: HashMap<ContentHash, usize> = covers
            .iter()
            .enumerate()
            .map(|(i, (_, h))| (*h, i))
            .collect();
        let mut sources = library.thumb_sources(&hashes).map_err(db_err)?;
        sources.sort_by_key(|s| order.get(&s.hash).copied().unwrap_or(usize::MAX));
        // The shows' posters first: they are the first thing a TV library shows.
        let posters = catalog
            .shows()
            .map_err(db_err)?
            .iter()
            .filter_map(|show| poster(library.roots(), show))
            .map(|(hash, path)| ThumbSource {
                hash,
                media_type: match path.extension().and_then(|e| e.to_str()) {
                    Some(e) if e.eq_ignore_ascii_case("png") => "image/png",
                    Some(e) if e.eq_ignore_ascii_case("webp") => "image/webp",
                    _ => "image/jpeg",
                }
                .to_owned(),
                size: 0,
                path,
            })
            .collect::<Vec<_>>();
        let has_posters = !posters.is_empty();
        sources.splice(0..0, posters);
        Ok(ThumbJob {
            posters: has_posters,
            thumbs: library.thumbs().with_renderer(renderer()),
            sources,
            uids,
        })
    }
}

/// The covers a look-up run brings, as `thumbs://ready` batches: which items a file's
/// cover stands for, and what is waiting to be sent.
pub struct CoverFeed {
    thumbs: Thumbs,
    items: HashMap<ContentHash, Vec<(String, CoverChoice)>>,
    waiting: Mutex<Emitted>,
}

impl CoverFeed {
    pub fn new(library: &Library) -> Result<CoverFeed, String> {
        let catalog = library.catalog();
        let uid_of: HashMap<i64, String> =
            crate::items::collect_all(catalog, &ItemFilter::default())?
                .into_iter()
                .map(|s| (s.id, s.uid))
                .collect();
        let ids: Vec<i64> = uid_of.keys().copied().collect();
        let mut items: HashMap<ContentHash, Vec<(String, CoverChoice)>> = HashMap::new();
        for (id, hash, choice) in catalog.cover_picks(&ids).map_err(db_err)? {
            if let Some(uid) = uid_of.get(&id) {
                items.entry(hash).or_default().push((uid.clone(), choice));
            }
        }
        Ok(CoverFeed {
            thumbs: library.thumbs(),
            items,
            waiting: Mutex::new(Emitted {
                at: None,
                ready: Vec::new(),
            }),
        })
    }

    /// The file `hash` has a cover now: its items show it, unless they chose not to.
    pub fn add(&self, hash: &ContentHash) {
        let mut ready = Vec::new();
        for (uid, choice) in self.items.get(hash).into_iter().flatten() {
            let Some((small, _)) = self.thumbs.cover(hash, ThumbSize::Small, *choice) else {
                continue;
            };
            let large = self.thumbs.cover(hash, ThumbSize::Large, *choice);
            ready.push(ThumbReady {
                uid: uid.clone(),
                thumb: text(small),
                thumb_large: large.map(|(path, _)| text(path)),
            });
        }
        crate::state::lock(&self.waiting).ready.append(&mut ready);
    }

    /// What is waiting, when it is time for a batch (else nothing).
    pub fn due(&self) -> Vec<ThumbReady> {
        let waiting = crate::state::lock(&self.waiting);
        let due = waiting.at.is_none_or(|t| t.elapsed() >= EMIT_EVERY);
        if waiting.ready.is_empty() || !(due || waiting.ready.len() >= BATCH) {
            return Vec::new();
        }
        drop(waiting);
        self.take()
    }

    /// Everything that is waiting.
    pub fn take(&self) -> Vec<ThumbReady> {
        let mut waiting = crate::state::lock(&self.waiting);
        waiting.at = Some(Instant::now());
        std::mem::take(&mut waiting.ready)
    }
}

/// Background thumbnail generation for one open library. A new job cancels the one
/// running; [`ThumbWorker::stop`] (on close) cancels and waits, so no event of a
/// closed library goes out afterwards.
#[derive(Default)]
pub struct ThumbWorker {
    run: Mutex<Option<(Arc<AtomicBool>, JoinHandle<()>)>>,
}

impl ThumbWorker {
    pub fn start<R: Runtime>(&self, app: &AppHandle<R>, job: ThumbJob) {
        let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cancel, handle)) = run.take() {
            cancel.store(true, Ordering::Release);
            let _ = handle.join();
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let app = app.clone();
        let spawned = std::thread::Builder::new()
            .name("archivist-thumbs".into())
            .spawn(move || work(&app, job, &flag));
        if let Ok(handle) = spawned {
            *run = Some((cancel, handle));
        }
    }

    pub fn stop(&self) {
        let taken = self.run.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some((cancel, handle)) = taken {
            cancel.store(true, Ordering::Release);
            let _ = handle.join();
        }
    }
}

struct Emitted {
    at: Option<Instant>,
    ready: Vec<ThumbReady>,
}

fn work<R: Runtime>(app: &AppHandle<R>, job: ThumbJob, cancel: &AtomicBool) {
    let state = Mutex::new(Emitted {
        at: None,
        ready: Vec::new(),
    });
    let flush = |state: &mut Emitted, progress: Option<ThumbsProgress>| {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        if !state.ready.is_empty() {
            let items = std::mem::take(&mut state.ready);
            let _ = app.emit(READY_EVENT, ThumbsReady { items });
        }
        if let Some(p) = progress {
            let _ = app.emit(PROGRESS_EVENT, p);
        }
        state.at = Some(Instant::now());
    };
    let sink = |p: ThumbProgress| {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(small) = hit(&job.thumbs, &p.hash, ThumbSize::Small) {
            let large = hit(&job.thumbs, &p.hash, ThumbSize::Large).map(text);
            for uid in job.uids.get(&p.hash).into_iter().flatten() {
                state.ready.push(ThumbReady {
                    uid: uid.clone(),
                    thumb: text(small.clone()),
                    thumb_large: large.clone(),
                });
            }
        }
        let due = state.at.is_none_or(|t| t.elapsed() >= EMIT_EVERY);
        if due || state.ready.len() >= BATCH {
            let progress = ThumbsProgress {
                done: p.done,
                total: p.total,
                finished: false,
            };
            flush(&mut state, Some(progress));
        }
    };
    // A panic must not take the app down: covers are a nicety.
    let report = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        job.thumbs.generate_all(&job.sources, &sink, cancel)
    }));
    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
    let total = report
        .as_ref()
        .map(|r| (r.generated + r.no_cover + r.errors.len()) as u64)
        .unwrap_or(0);
    flush(
        &mut state,
        Some(ThumbsProgress {
            done: total,
            total,
            finished: true,
        }),
    );
    // Posters belong to shows, not items: tell the list of shows to look again.
    if job.posters && !cancel.load(Ordering::Acquire) {
        let _ = app.emit(READY_EVENT, ThumbsReady { items: Vec::new() });
    }
}

// ---- The thumbnail scheme (S14) --------------------------------------------------------

/// Covers are served on their own URI scheme rather than the asset protocol: only image
/// files inside the open library's thumbnail folder, always with an image type (never a
/// document a planted file could turn into).
pub const SCHEME: &str = "archivist-thumb";

/// Answer one request on the [`SCHEME`]: the URL's path is the thumbnail's absolute path
/// (`convertFileSrc(path, "archivist-thumb")`).
pub fn respond<R: Runtime>(
    app: &AppHandle<R>,
    request: &tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<Vec<u8>> {
    use crate::reader::{decode, plain};
    use tauri::http::{header, Response, StatusCode};
    use tauri::Manager;
    if request.method() != tauri::http::Method::GET {
        return plain(StatusCode::METHOD_NOT_ALLOWED, "Only GET.");
    }
    let not_found = || plain(StatusCode::NOT_FOUND, "No such cover.");
    let path = PathBuf::from(decode(request.uri().path().trim_start_matches('/')));
    let mime = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        _ => return not_found(),
    };
    let dir = app
        .state::<crate::state::AppState>()
        .with(|open| Ok(cache(&open.root).dir().to_owned()));
    let (Ok(dir), Ok(real)) = (dir, path.canonicalize()) else {
        return not_found();
    };
    let Ok(real_dir) = dir.canonicalize() else {
        return not_found();
    };
    if !real.starts_with(&real_dir) {
        return not_found();
    }
    let Ok(bytes) = std::fs::read(&real) else {
        return not_found();
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header("X-Content-Type-Options", "nosniff")
        .header("Content-Security-Policy", "default-src 'none'; sandbox")
        .header(header::CACHE_CONTROL, "private, max-age=3600")
        .body(bytes)
        .expect("valid response")
}

/// Register the [`SCHEME`] on `builder` (main window only).
pub fn register<R: Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    use tauri::http::StatusCode;
    builder.register_asynchronous_uri_scheme_protocol(SCHEME, |ctx, request, responder| {
        if ctx.webview_label() != "main" {
            responder.respond(crate::reader::plain(
                StatusCode::FORBIDDEN,
                "Not for this window.",
            ));
            return;
        }
        let app = ctx.app_handle().clone();
        let spawned = std::thread::Builder::new()
            .name("archivist-thumb".into())
            .spawn(move || responder.respond(respond(&app, &request)));
        if spawned.is_err() {
            eprintln!("archivist: could not start a cover thread");
        }
    })
}
