mod index;
mod output;

use anyhow::{Context, Result};
use archivist_core::{
    backup, providers, recent, stamp, teach_candidates, AssignOptions, CoverChoice, ItemFilter,
    Library, LibraryConfig, LibraryWarning, LocationWarning, OpenOptions, PlanScope, Preset,
    ProviderScope, ReadOnlyLibrary, RenderConfig, SuggestionFilter, HIGH_CONFIDENCE, META_DIR,
};
use clap::{Parser, Subcommand};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

/// Organize document libraries (comics, TTRPGs, books, …).
#[derive(Parser)]
#[command(name = "archivist", version = archivist_core::VERSION)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Open the library even though another computer seems to have it open (only if
    /// that computer is off or crashed, or the sync is behind).
    #[arg(long, global = true)]
    force_open: bool,
    /// When the library's catalog is missing, start a new, empty one instead of
    /// stopping (only if no snapshot will do: see `backups` and `restore`).
    #[arg(long, global = true)]
    new_catalog: bool,
}

/// `--force-open` was given.
static FORCE_OPEN: AtomicBool = AtomicBool::new(false);
/// `--new-catalog` was given.
static NEW_CATALOG: AtomicBool = AtomicBool::new(false);

#[derive(Subcommand)]
enum FolderAction {
    /// List them, with where they are and how many items they hold.
    List,
    /// Make a folder part of the library.
    Add { path: PathBuf },
    /// Say where a folder is now (its drive has another letter, or this is another computer).
    Locate { name: String, path: PathBuf },
    /// Take a folder out: the library forgets its items; the files stay where they are.
    Remove { name: String },
}

#[derive(Subcommand)]
enum Command {
    /// Turn a folder into a library.
    Init {
        /// Folder to turn into a library.
        dir: PathBuf,
        /// Display name (defaults to the folder name).
        #[arg(long)]
        name: Option<String>,
        /// Library type: one of `archivist types`.
        #[arg(long = "type", default_value = "custom")]
        kind: String,
    },
    /// Serve your libraries to an MCP client (Claude Desktop, Claude Code, Codex, …) on
    /// stdin and stdout: the assistant's tools (design §7.5). Its answers are queued for
    /// the app (or `archivist assistant-import`) to apply.
    Mcp {
        /// Serve only this library folder (default: every recent library).
        dir: Option<PathBuf>,
    },
    /// Apply the assistant's queued answers to the library now.
    AssistantImport {
        /// The library folder.
        dir: PathBuf,
    },
    /// List recently opened libraries (shared with the app), newest first.
    Recent {
        /// Remove this library folder from the list instead.
        #[arg(long, value_name = "DIR")]
        forget: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Render cover thumbnails for every item (normally done on demand).
    Thumbs {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Delete the thumbnail cache instead.
        #[arg(long)]
        clear: bool,
        /// Print the report as JSON instead of text.
        #[arg(long)]
        json: bool,
        /// PDFium library for drawing PDF pages (with --render-helper; default:
        /// $ARCHIVIST_PDFIUM). Without both, PDFs get no cover.
        #[arg(long, value_name = "FILE")]
        pdfium: Option<PathBuf>,
        /// The archivist-render helper that draws PDF pages (default:
        /// $ARCHIVIST_RENDER_HELPER).
        #[arg(long, value_name = "FILE")]
        render_helper: Option<PathBuf>,
    },
    /// Show a library's configuration.
    Info {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// List the built-in library types.
    Types,
    /// Scan the library folder and update the catalog.
    Scan {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Print the report as JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// List items, sorted by title.
    Ls {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Full-text search over titles and paths.
        #[arg(long, short)]
        search: Option<String>,
        /// Only items with this status (inbox, proposed, accepted, filed).
        #[arg(long)]
        status: Option<String>,
        /// Maximum number of items to print.
        #[arg(long, short = 'n', default_value_t = 50)]
        limit: usize,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Show content stored at more than one path.
    Dups {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Show catalog statistics.
    Stats {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Analyze the library: extract metadata, propose an ontology and suggest a place
    /// for every undecided item.
    Analyze {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Print the report as JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Show the ontology as an indented tree with item counts (`?` = proposed).
    Tree {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Show node ids (for `node` commands).
        #[arg(long)]
        ids: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// List pending suggestions, most confident first.
    Suggestions {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Only suggestions at least this confident.
        #[arg(long)]
        min: Option<f64>,
        /// Only suggestions at most this confident.
        #[arg(long)]
        max: Option<f64>,
        /// Maximum number of suggestions to print.
        #[arg(long, short = 'n', default_value_t = 100)]
        limit: usize,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Accept suggestions: `accept [dir] <uid>…` or `accept [dir] --all-above 0.8`.
    Accept {
        /// Optional library folder, then item uids (or unique prefixes).
        args: Vec<String>,
        /// Accept every suggestion at least this confident.
        #[arg(long)]
        all_above: Option<f64>,
    },
    /// Reject suggestions: `reject [dir] <uid>…`.
    Reject {
        /// Optional library folder, then item uids (or unique prefixes).
        args: Vec<String>,
    },
    /// Place an item by hand: `assign [dir] <uid> "D&D/5e/Adventures/Curse of Strahd"`.
    /// The correction applies to this item only, unless `--teach` is given.
    Assign {
        /// Optional library folder, the item uid (or prefix) and the path of names.
        args: Vec<String>,
        /// Extra fields, `key=value` (repeatable).
        #[arg(long = "field")]
        fields: Vec<String>,
        /// Also file what analysis extracted for this item (e.g. a series name it read)
        /// under the chosen nodes from now on, so similar items follow.
        #[arg(long)]
        teach: bool,
    },
    /// List the automatic catalog snapshots, newest first.
    Backups {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Replace the catalog with a snapshot: `restore [dir] <snapshot>` or
    /// `restore [dir] --latest`. Works when the catalog cannot be opened.
    Restore {
        /// Optional library folder, then the snapshot id (see `backups`).
        args: Vec<String>,
        /// Restore the newest snapshot.
        #[arg(long)]
        latest: bool,
    },
    /// Edit the ontology: `node [dir] rename <node> <name>`, `merge <into> <node>…`,
    /// `confirm <node>`, `reject <node>`, `alias <node> <alias>`.
    /// A node is its id (see `tree --ids`) or its path of names (`D&D/5e`).
    Node {
        /// Optional library folder, the action and its arguments.
        args: Vec<String>,
    },
    /// Tags grouped by facet: `tags [dir]` lists the tag groups with their use;
    /// `tags [dir] show <uid>` an item's tags and where they came from;
    /// `add <uid> <group> <name>` / `remove <uid> <group> <name>` edit them (a removed
    /// tag stays removed); `remove-source <source>` removes every tag from one source
    /// (`provider:comicvine`); `group-add <label>`, `group-remove <id>`; `refresh`
    /// applies what files and look-ups say again.
    Tags {
        /// Optional library folder, then an action and its arguments.
        args: Vec<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// An item's cover: `cover [dir] <uid>` shows whether its file has a cover of its own
    /// and whether there is an online one (downloaded by `providers run` from Open
    /// Library for books without one), and which is shown; `cover [dir] <uid>
    /// auto|file|online` chooses (`auto`: the file's own, else the online one).
    Cover {
        /// Optional library folder, the item uid (or prefix), and optionally the choice.
        args: Vec<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Show where accepted items would be filed (before → after), without moving.
    Plan {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Print the plan as JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// File accepted items: move and rename them to their template paths.
    Organize {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Do not ask for confirmation.
        #[arg(long, short)]
        yes: bool,
        /// Print the report as JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Undo an applied plan: `undo [dir] <plan-id>` or `undo [dir] --last`.
    Undo {
        /// Optional library folder, then the plan id (see `history`).
        args: Vec<String>,
        /// Undo the most recent plan that can be undone.
        #[arg(long)]
        last: bool,
    },
    /// List applied plans, newest first.
    History {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Tag providers (`[providers]` in library.toml): `providers [dir]` lists them with
    /// what runs or where data goes, and whether this computer approved them;
    /// `providers [dir] approve <id>` / `revoke <id>` grant or withdraw this computer's
    /// consent; `set-key <id>` / `clear-key <id>` keep an API key in the OS keychain
    /// (read from stdin), `set-login <id> <user>` a user name and password (Metron);
    /// `auto on|off` runs the approved providers after each scan on this computer
    /// (sets `[providers] auto` and this computer's consent);
    /// `run [uid…]` asks the approved providers about the inbox (or
    /// the given items, or `--all`; `--refresh` ignores saved answers).
    Providers {
        /// Optional library folder, then an action and its arguments.
        args: Vec<String>,
        /// Approve without asking.
        #[arg(long, short)]
        yes: bool,
        /// `run`: ask about every item, not only the inbox.
        #[arg(long)]
        all: bool,
        /// `run`: ask again instead of using saved answers.
        #[arg(long)]
        refresh: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Search inside books: read the text of the library's PDFs into this computer's
    /// search index (`index --on` turns indexing on for this library here and runs a
    /// pass; `--off` turns it off, keeping the index, `--off --delete` also deletes it;
    /// `--status` shows what is covered, `--estimate` what indexing would take; `--list`
    /// and `--delete-all` manage every index on this computer). Works while the app has
    /// the library open.
    Index {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Show what the index covers instead.
        #[arg(long)]
        status: bool,
        /// Turn indexing on for this library on this computer, then index.
        #[arg(long, conflicts_with = "off")]
        on: bool,
        /// Turn indexing off for this library on this computer (keeps the index unless
        /// `--delete` is given too).
        #[arg(long)]
        off: bool,
        /// With `--off`: also delete this library's index on this computer.
        #[arg(long, requires = "off")]
        delete: bool,
        /// Show how many pages, how much space and roughly how long indexing this
        /// library takes.
        #[arg(long)]
        estimate: bool,
        /// List every search index on this computer with its size (no library needed).
        #[arg(long, conflicts_with_all = ["on", "off", "status", "estimate"])]
        list: bool,
        /// Delete every search index on this computer and turn indexing off for those
        /// libraries (no library needed).
        #[arg(long, conflicts_with_all = ["on", "off", "status", "estimate", "list"])]
        delete_all: bool,
        /// Delete the indexes of libraries not opened for 90 days (no library needed).
        #[arg(long, conflicts_with_all = ["on", "off", "status", "estimate", "list", "delete_all"])]
        delete_old: bool,
        /// Delete the text of files no longer in this library now, instead of after 30
        /// days.
        #[arg(long, conflicts_with_all = ["on", "off", "status", "estimate"])]
        purge_unused: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Search inside books: `search [dir] <query>`. Words must all be on one page
    /// ("grappling" also finds "grapple"), "exact phrase", -word to exclude, a OR b.
    /// Each hit cites the exact file (full hash) and page.
    Search {
        /// Optional library folder, then the query.
        args: Vec<String>,
        /// Only books under this place (names separated by `/`, e.g. "D&D/5e").
        #[arg(long)]
        place: Option<String>,
        /// Only books with this tag, `group=name` (repeatable; groups must all match).
        #[arg(long = "tag")]
        tags: Vec<String>,
        /// Only books with a file of this type (PDF, EPUB, …; repeatable).
        #[arg(long = "type")]
        types: Vec<String>,
        /// Only books with this reading status (unmarked, reading, read).
        #[arg(long)]
        reading: Option<String>,
        /// Only items with this status (inbox, proposed, accepted, filed).
        #[arg(long)]
        status: Option<String>,
        /// Only this item (uid): "more in this book".
        #[arg(long)]
        item: Option<String>,
        /// Books to show.
        #[arg(long, default_value_t = 50)]
        books: usize,
        /// Pages shown per book.
        #[arg(long, default_value_t = 3)]
        pages: usize,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// The stored text of one page: `page [dir] <hash> <page>` (the page index of a
    /// citation, 0-based; `b3:…#p=12` works too), or of the EPUB section a citation
    /// `b3:…#spine=4&char=1830` points into.
    Page {
        /// Optional library folder, then the hash (or a unique prefix) and the page.
        args: Vec<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// The library's additional folders: more places on disk (another drive, say) whose files
    /// belong to it. Organize keeps every file in the folder it is in.
    Folder {
        #[command(subcommand)]
        action: FolderAction,
        /// Any folder inside the library (defaults to the current directory).
        #[arg(long, global = true)]
        dir: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long, global = true)]
        json: bool,
    },
    /// Delete the library: its `.archivist` folder (catalog, tags and places, reading
    /// progress, Organize history, backups, covers) and its search index on this
    /// computer. Your files and folders stay exactly where they are.
    DeleteLibrary {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Do not ask for confirmation (needed when not run from a terminal).
        #[arg(long, short)]
        yes: bool,
        /// Print the report as JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Finish (or with --rollback, reverse) interrupted plans.
    Resume {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Reverse the interrupted plans instead of finishing them.
        #[arg(long)]
        rollback: bool,
    },
}

/// The root of the library enclosing `dir` (or the current directory).
fn library_root(dir: Option<PathBuf>) -> Result<PathBuf> {
    let start = match dir {
        Some(dir) => dir,
        None => std::env::current_dir()?,
    };
    Library::find(&start).with_context(|| format!("{} is not inside a library", start.display()))
}

/// Open the library enclosing `dir` (or the current directory).
fn open_library(dir: Option<PathBuf>) -> Result<Library> {
    let options = OpenOptions {
        force: FORCE_OPEN.load(Ordering::Relaxed),
    };
    let root = library_root(dir)?;
    let mut library = if NEW_CATALOG.load(Ordering::Relaxed) {
        Library::open_new_catalog(root, options)?
    } else {
        Library::open_with(root, options)?
    };
    // PDF covers, details and text excerpts need the PDF helper: from the environment
    // here (`thumbs` also takes it as options).
    library.set_renderer(RenderConfig::from_env().filter(RenderConfig::is_available));
    remember(library.root(), library.config());
    Ok(library)
}

/// Open the library enclosing `dir` (or the current directory) for reading only: no
/// lock and no stamp, so the command works while the app has the library open (design
/// §3). What only a writing open can do first (migrate an older catalog, finish an
/// interrupted restore, start a catalog with `--new-catalog`) is done by opening it
/// for writing once, as these commands always did; if that fails too (the app has it
/// open), the read-only open's explanation is shown.
fn open_read_only(dir: Option<PathBuf>) -> Result<ReadOnlyLibrary> {
    use archivist_core::Error as E;
    let root = library_root(dir)?;
    let writing_open_fixes = |e: &E| match e {
        E::CatalogNeedsUpgrade { .. } | E::RestorePending => true,
        E::CatalogMissing { .. } => NEW_CATALOG.load(Ordering::Relaxed),
        _ => false,
    };
    let library = match ReadOnlyLibrary::open(&root) {
        Ok(library) => library,
        Err(e) if writing_open_fixes(&e) => {
            match open_library(Some(root.clone())) {
                Ok(writer) => drop(writer),
                Err(_) => return Err(e.into()),
            }
            ReadOnlyLibrary::open(&root)?
        }
        Err(e) => return Err(e.into()),
    };
    remember(library.root(), library.config());
    Ok(library)
}

/// Put the library at `root` at the top of the recent list (shared with the app).
fn remember(root: &Path, config: &LibraryConfig) {
    let root: PathBuf = std::path::absolute(root)
        .unwrap_or_else(|_| root.to_owned())
        .components()
        .collect();
    recent::touch(&root, &config.name, &config.kind, None);
}

/// Exit quietly when stdout is closed early (`archivist tree | head`) instead of
/// panicking in `println!`.
fn quiet_broken_pipe() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| info.payload().downcast_ref::<&str>().copied())
            .unwrap_or_default();
        if message.contains("failed printing to stdout") && message.contains("pipe") {
            std::process::exit(0);
        }
        default(info);
    }));
}

fn main() -> Result<()> {
    // Started as the archive helper (RAR / 7z are parsed out of process): serve and exit.
    archivist_core::unpack::init();
    // The command dispatch below is one large function; unoptimised builds need more
    // than the 1 MB main-thread stack Windows gives, so it runs on a thread of its own.
    std::thread::Builder::new()
        .name("archivist".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(run)
        .context("starting the main thread")?
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

fn run() -> Result<()> {
    quiet_broken_pipe();
    let cli = Cli::parse();
    FORCE_OPEN.store(cli.force_open, Ordering::Relaxed);
    NEW_CATALOG.store(cli.new_catalog, Ordering::Relaxed);
    match cli.command {
        Command::Init { dir, name, kind } => {
            let name = match name {
                Some(name) => name,
                None => dir
                    .canonicalize()
                    .with_context(|| format!("cannot open {}", dir.display()))?
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Library".into()),
            };
            let library = Library::create(&dir, &name, &kind)?;
            remember(library.root(), library.config());
            println!(
                "Created {} library '{}' in {}",
                library.config().kind,
                library.config().name,
                library.root().display()
            );
        }
        Command::Recent { forget, json } => {
            if let Some(dir) = forget {
                let root: PathBuf = std::path::absolute(&dir)?.components().collect();
                if !recent::remove(&root) {
                    anyhow::bail!("{} is not on the recent list", root.display());
                }
                return Ok(());
            }
            let list = recent::list();
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else if list.is_empty() {
                println!("No libraries opened yet.");
            } else {
                output::print_recent(&list);
            }
        }
        Command::Thumbs {
            dir,
            clear,
            json,
            pdfium,
            render_helper,
        } => {
            let mut library = open_library(dir)?;
            let env = |name| {
                std::env::var_os(name)
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            };
            let helper = render_helper.or_else(|| env(archivist_core::thumbs::render::HELPER_ENV));
            let pdfium = pdfium.or_else(|| env(archivist_core::thumbs::render::PDFIUM_ENV));
            match (helper, pdfium) {
                (Some(helper), Some(pdfium)) => {
                    let renderer = RenderConfig::new(helper, pdfium);
                    for file in [renderer.helper(), renderer.pdfium()] {
                        if !file.is_file() {
                            anyhow::bail!("{} does not exist", file.display());
                        }
                    }
                    library.set_renderer(Some(renderer));
                }
                (None, None) => {}
                _ => anyhow::bail!(
                    "drawing PDF pages needs both --pdfium and --render-helper \
                     (or ARCHIVIST_PDFIUM and ARCHIVIST_RENDER_HELPER)"
                ),
            }
            if clear {
                library.thumbs().clear()?;
                println!("Removed the thumbnail cache.");
                return Ok(());
            }
            let hashes: Vec<_> = library
                .catalog()
                .cover_hashes_all()?
                .into_iter()
                .map(|(_, hash)| hash)
                .collect();
            let progress = output::StderrProgress::new();
            let cancel = archivist_core::interrupt::cancel_on_ctrl_c();
            let report = library.thumbnails_generate(&hashes, &progress, cancel)?;
            progress.clear();
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "{} rendered, {} already cached, {} without a cover, {} not on disk",
                    report.generated, report.cached, report.no_cover, report.unavailable
                );
                for (hash, error) in &report.errors {
                    println!("  could not read {hash}: {error}");
                }
            }
        }
        Command::Info { dir, json } => {
            let library = open_read_only(dir)?;
            let config = library.config();
            // What opening found that still holds: the location and conflict copies.
            let warnings: Vec<LibraryWarning> = library
                .location_warning()
                .map(|w| match w {
                    LocationWarning::SyncFolder => LibraryWarning::SyncFolder,
                    LocationWarning::NetworkShare => LibraryWarning::NetworkShare,
                })
                .into_iter()
                .chain(
                    stamp::conflict_copies(&library.root().join(META_DIR))
                        .into_iter()
                        .map(|file| LibraryWarning::ConflictCopy { file }),
                )
                .collect();
            if json {
                let info = serde_json::json!({
                    "config": config,
                    "location_warning": library.location_warning(),
                    "warnings": warnings,
                    "backups": backup::list(library.root())?.len(),
                });
                println!("{}", serde_json::to_string_pretty(&info)?);
            } else {
                println!("Name:     {}", config.name);
                println!("Type:     {}", config.kind);
                println!("Root:     {}", library.root().display());
                println!("Levels:   {}", config.schema.levels.join(" › "));
                println!("Template: {}", config.schema.template);
                println!("Backups:  {}", backup::list(library.root())?.len());
                for warning in &warnings {
                    println!("Warning:  {warning}");
                }
            }
        }
        Command::Folder { action, dir, json } => match action {
            FolderAction::List => {
                let library = open_read_only(dir)?;
                let folders = library.folders()?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&folders)?);
                } else {
                    println!("{} (the library folder)", library.root().display());
                    for f in &folders {
                        let place = match &f.path {
                            Some(path) if f.available => path.display().to_string(),
                            Some(path) => format!("{} (not connected)", path.display()),
                            None => format!("not set up on this computer (was {})", f.hint),
                        };
                        println!("{}: {place}, {} items", f.name, f.items);
                    }
                }
            }
            FolderAction::Add { path } => {
                let name = open_library(dir)?.folder_add(&path)?;
                if json {
                    println!("{}", serde_json::json!({ "name": name }));
                } else {
                    println!("Added '{name}'. Run `archivist scan` to catalog its files.");
                }
            }
            FolderAction::Locate { name, path } => {
                open_library(dir)?.folder_locate(&name, &path)?;
                if json {
                    println!("{}", serde_json::json!({ "name": name }));
                } else {
                    println!("'{name}' is at {} now.", path.display());
                }
            }
            FolderAction::Remove { name } => {
                let report = open_library(dir)?.folder_remove(&name)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "Took '{name}' out of the library ({} items). Its files are untouched.",
                        report.items
                    );
                }
            }
        },
        Command::DeleteLibrary { dir, yes, json } => {
            let library = open_library(dir)?;
            library.check_delete()?;
            if !yes {
                use std::io::IsTerminal;
                if !std::io::stdin().is_terminal() {
                    anyhow::bail!(
                        "not deleting without confirmation: run it in a terminal, or pass --yes"
                    );
                }
                println!(
                    "Archivist forgets the library '{}' in {}: its catalog, tags and places,                      reading progress, Organize history, backups, covers and search index.                      Your files and folders stay exactly where they are.",
                    library.config().name,
                    library.root().display()
                );
                if !confirm("Delete the library?")? {
                    println!("Nothing was deleted.");
                    return Ok(());
                }
            }
            let report = library.delete()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Deleted the library '{}' ({} of library data, {} of search index).                      Your files are untouched.",
                    report.name,
                    output::human_bytes(report.meta_bytes),
                    output::human_bytes(report.index_bytes)
                );
                if let Some(left) = &report.leftover {
                    println!(
                        "Some of it could not be removed (a program is using it);                          you can delete {} yourself.",
                        left.display()
                    );
                }
            }
        }
        Command::Types => {
            for preset in Preset::all() {
                println!("{:<8} {}: {}", preset.id, preset.label, preset.description);
            }
        }
        Command::Scan { dir, json } => {
            let mut library = open_library(dir)?;
            let started = Instant::now();
            let progress = output::StderrProgress::new();
            // TODO: wire Ctrl-C to this flag.
            let cancel = archivist_core::interrupt::cancel_on_ctrl_c();
            let report = library.scan(&progress, cancel)?;
            progress.clear();
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                output::print_scan_report(&report, started.elapsed());
            }
            // `[providers] auto = true`: ask the providers this computer approved.
            if providers::auto(&library) {
                let progress = output::StderrProgress::new();
                let report = library.providers_run(&ProviderScope::Inbox, &progress, cancel)?;
                progress.clear();
                if !json && !report.providers.is_empty() {
                    output::print_provider_report(&report);
                }
            }
        }
        Command::Ls {
            dir,
            search,
            status,
            limit,
            json,
        } => {
            let library = open_read_only(dir)?;
            let filter = ItemFilter {
                text: search,
                status,
                ..ItemFilter::default()
            };
            let mut items = Vec::new();
            let mut cursor = None;
            let mut more = false;
            while items.len() < limit {
                let page = library.items_query(&filter, cursor.as_ref(), limit - items.len())?;
                items.extend(page.items);
                match page.next {
                    Some(next) => {
                        cursor = Some(next);
                        more = true;
                    }
                    None => {
                        more = false;
                        break;
                    }
                }
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&items)?);
            } else {
                output::print_items(&items);
                if more {
                    eprintln!("(more items; raise --limit to see them)");
                }
            }
        }
        Command::Dups { dir, json } => {
            let library = open_read_only(dir)?;
            let groups = library.duplicates()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&groups)?);
            } else {
                output::print_duplicates(&groups);
            }
        }
        Command::Mcp { dir } => {
            let renderer = RenderConfig::from_env().filter(RenderConfig::is_available);
            let stdin = std::io::stdin();
            let libraries = match dir {
                Some(dir) => archivist_core::mcp::Libraries::One(dir),
                None => archivist_core::mcp::Libraries::Recent(archivist_core::RecentList::user()),
            };
            archivist_core::mcp::serve(libraries, renderer, stdin.lock(), std::io::stdout())?;
        }
        Command::AssistantImport { dir } => {
            let mut library = open_library(Some(dir))?;
            let report = library.assistant_import()?;
            println!("applied {}", report.applied);
            for failed in &report.failed {
                println!("failed  {failed}");
            }
        }
        Command::Stats { dir, json } => {
            let library = open_read_only(dir)?;
            let stats = library.stats()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&stats)?);
            } else {
                output::print_stats(&stats);
            }
        }
        Command::Analyze { dir, json } => {
            let mut library = open_library(dir)?;
            let started = Instant::now();
            let progress = output::StderrProgress::new();
            // TODO: wire Ctrl-C to this flag.
            let cancel = archivist_core::interrupt::cancel_on_ctrl_c();
            let report = library.analyze(&progress, cancel)?;
            progress.clear();
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                output::print_analyze_report(&report, started.elapsed());
            }
        }
        Command::Tree { dir, ids, json } => {
            let library = open_read_only(dir)?;
            let tree = library.ontology_tree()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&tree)?);
            } else {
                output::print_tree(&tree, ids);
            }
        }
        Command::Suggestions {
            dir,
            min,
            max,
            limit,
            json,
        } => {
            let library = open_read_only(dir)?;
            let filter = SuggestionFilter {
                min_confidence: min,
                max_confidence: max,
            };
            let mut suggestions = Vec::new();
            let mut cursor = None;
            let mut more = false;
            while suggestions.len() < limit {
                let page = library.suggestions_list(
                    &filter,
                    cursor.as_ref(),
                    limit - suggestions.len(),
                )?;
                suggestions.extend(page.suggestions);
                more = page.next.is_some();
                match page.next {
                    Some(next) => cursor = Some(next),
                    None => break,
                }
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&suggestions)?);
            } else {
                output::print_suggestions(&suggestions);
                if more {
                    eprintln!("(more suggestions; raise --limit to see them)");
                }
            }
        }
        Command::Accept { args, all_above } => {
            let (dir, uids) = split_dir(args, usize::from(all_above.is_none()));
            let mut library = open_library(dir)?;
            if let Some(min) = all_above {
                let count = library.catalog_mut().accept_all(min)?;
                println!("Accepted {count} suggestions with confidence ≥ {min}");
            } else if uids.is_empty() {
                anyhow::bail!("give item uids or --all-above (e.g. --all-above {HIGH_CONFIDENCE})");
            }
            for prefix in &uids {
                let uid = library.catalog().item_resolve_uid(prefix)?;
                library.catalog_mut().suggestion_accept(&uid)?;
                println!("Accepted {}", short(&uid));
            }
        }
        Command::Reject { args } => {
            let (dir, uids) = split_dir(args, 1);
            let mut library = open_library(dir)?;
            for prefix in &uids {
                let uid = library.catalog().item_resolve_uid(prefix)?;
                library.catalog_mut().suggestion_reject(&uid)?;
                println!("Rejected the suggestion for {}", short(&uid));
            }
        }
        Command::Assign {
            args,
            fields,
            teach,
        } => {
            let (dir, rest) = split_dir(args, 2);
            let [prefix, path] = rest.as_slice() else {
                anyhow::bail!("usage: archivist assign [dir] <uid> \"Level/Level/…\"");
            };
            let mut library = open_library(dir)?;
            let uid = library.catalog().item_resolve_uid(prefix)?;
            let mut map = serde_json::Map::new();
            for field in &fields {
                let (key, value) = field
                    .split_once('=')
                    .with_context(|| format!("--field {field}: expected key=value"))?;
                let value = value
                    .parse::<i64>()
                    .map(serde_json::Value::from)
                    .unwrap_or_else(|_| serde_json::Value::from(value));
                map.insert(key.trim().to_owned(), value);
            }
            let names: Vec<&str> = path.split('/').collect();
            let mut options = AssignOptions::default();
            if teach {
                if let Some(suggestion) = library.catalog().suggestion_get(&uid)? {
                    options.teach = teach_candidates(&suggestion)
                        .into_iter()
                        .filter(|c| {
                            !names
                                .iter()
                                .any(|n| n.trim().eq_ignore_ascii_case(&c.value))
                        })
                        .map(|c| c.value)
                        .collect();
                }
            }
            let place = library.item_assign_path_with(&uid, &names, map, &options)?;
            let mut shown = Vec::new();
            for id in &place {
                if let Some(node) = library.catalog().node_get(*id)? {
                    shown.push(node.name);
                }
            }
            let shown = if shown.is_empty() {
                "(nowhere)".to_owned()
            } else {
                shown.join(" › ")
            };
            println!("Assigned {} to {shown}", short(&uid));
            for value in &options.teach {
                println!("  '{value}' is now filed there too");
            }
        }
        Command::Backups { dir, json } => {
            let root = library_root(dir)?;
            let backups = backup::list(&root)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&backups)?);
            } else if backups.is_empty() {
                println!("No snapshots yet (one is taken when the library is opened).");
            } else {
                for b in &backups {
                    println!("{}  {:>10} bytes", b.id, b.size);
                }
            }
        }
        Command::Restore { args, latest } => {
            let (dir, rest) = split_dir(args, usize::from(!latest));
            let root = library_root(dir)?;
            let id = match (latest, rest.as_slice()) {
                (true, []) => backup::list(&root)?
                    .first()
                    .map(|b| b.id.clone())
                    .context("there are no snapshots to restore")?,
                (false, [id]) => id.clone(),
                _ => anyhow::bail!("usage: archivist restore [dir] <snapshot> | --latest"),
            };
            let options = OpenOptions {
                force: FORCE_OPEN.load(Ordering::Relaxed),
            };
            backup::restore_with(&root, &id, options)?;
            println!(
                "Restored snapshot {id}; the replaced catalog was kept in .archivist/{}/. \
                 Run `archivist scan` to reconcile the files.",
                backup::BACKUP_DIR
            );
        }
        Command::Node { args } => {
            let (dir, rest) = split_dir(args, 2);
            let mut library = open_library(dir)?;
            node_command(&mut library, &rest)?;
        }
        Command::Cover { args, json } => {
            let usage = "usage: archivist cover [dir] <uid> [auto|file|online]";
            let (dir, rest) = split_dir(args, 1);
            let mut library = open_library(dir)?;
            let (prefix, choice) = match rest.as_slice() {
                [uid] => (uid, None),
                [uid, choice] => (
                    uid,
                    Some(CoverChoice::parse(choice).with_context(|| {
                        format!("'{choice}' is not auto, file or online\n{usage}")
                    })?),
                ),
                _ => anyhow::bail!(usage),
            };
            let uid = library.catalog().item_resolve_uid(prefix)?;
            let status = match choice {
                Some(choice) => library.set_cover_choice(&uid, choice)?,
                None => library.cover_status(&uid)?,
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                output::print_cover(short(&uid), status.as_ref());
            }
        }
        Command::Tags { args, json } => {
            let (dir, rest) = split_dir(args, 0);
            let mut library = open_library(dir)?;
            tags_command(&mut library, &rest, json)?;
        }
        Command::Plan { dir, json } => {
            let library = open_library(dir)?;
            warn_pending(&library)?;
            let plan = library.plan(&PlanScope::All)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&plan)?);
            } else {
                output::print_plan(&plan);
            }
        }
        Command::Organize { dir, yes, json } => {
            let mut library = open_library(dir)?;
            let plan = library.plan(&PlanScope::All)?;
            if plan.moves.is_empty() && plan.items.iter().all(|i| i.blocked || i.status == "filed")
            {
                println!("Nothing to organize.");
                if !plan.collisions.is_empty() {
                    output::print_plan(&plan);
                }
                return Ok(());
            }
            if !yes {
                output::print_plan(&plan);
                if !confirm(&format!("{}?", plan.summary()))? {
                    println!("Nothing was changed.");
                    return Ok(());
                }
            }
            let progress = output::StderrProgress::new();
            let cancel = archivist_core::interrupt::cancel_on_ctrl_c();
            let report = library.apply(&plan, &progress, cancel)?;
            progress.clear();
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                output::print_filing_report("Organized", &report);
            }
        }
        Command::Undo { args, last } => {
            let (dir, rest) = split_dir(args, usize::from(!last));
            let mut library = open_library(dir)?;
            let id = match (last, rest.as_slice()) {
                (true, []) => library
                    .last_undoable()?
                    .context("there is no applied plan to undo")?,
                (false, [id]) => id.clone(),
                _ => anyhow::bail!("usage: archivist undo [dir] <plan-id> | --last"),
            };
            let progress = output::StderrProgress::new();
            let report = library.undo(
                &id,
                &progress,
                archivist_core::interrupt::cancel_on_ctrl_c(),
            )?;
            progress.clear();
            output::print_filing_report("Undid", &report);
        }
        Command::History { dir, json } => {
            let library = open_read_only(dir)?;
            let history = library.history_list()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&history)?);
            } else {
                output::print_history(&history);
            }
        }
        Command::Providers {
            args,
            yes,
            all,
            refresh,
            json,
        } => providers_command(args, yes, all, refresh, json)?,
        Command::Index {
            dir,
            status,
            on,
            off,
            delete,
            estimate,
            list,
            delete_all,
            delete_old,
            purge_unused,
            json,
        } => {
            if list || delete_all || delete_old {
                index::indexes_command(list, delete_all, delete_old, json)?;
            } else {
                let library = open_read_only(dir)?;
                index::index_command(
                    &library,
                    &index::IndexArgs {
                        status,
                        on,
                        off,
                        delete,
                        estimate,
                        purge_unused,
                        json,
                    },
                )?;
            }
        }
        Command::Search {
            args,
            place,
            tags,
            types,
            reading,
            status,
            item,
            books,
            pages,
            json,
        } => {
            let (dir, words) = split_dir(args, 1);
            if words.is_empty() {
                anyhow::bail!("give a query, e.g. archivist search \"ice dragon\" lair");
            }
            let library = open_read_only(dir)?;
            index::search_command(
                &library,
                index::SearchArgs {
                    query: words.join(" "),
                    place,
                    tags,
                    types,
                    reading,
                    status,
                    item,
                    books,
                    pages,
                    json,
                },
            )?;
        }
        Command::Page { args, json } => {
            let (dir, rest) = split_dir(args, 1);
            let (hash, page) = match rest.as_slice() {
                [cite] if cite.contains('#') => {
                    let (hash, place) = cite.split_once('#').expect("checked");
                    (hash.to_owned(), place.to_owned())
                }
                [hash, page] => (hash.clone(), page.clone()),
                _ => anyhow::bail!(
                    "give a hash and a page index (or a citation b3:…#p=N or b3:…#spine=S&char=N)"
                ),
            };
            let library = open_read_only(dir)?;
            index::page_command(&library, &hash, &page, json)?;
        }
        Command::Resume { dir, rollback } => {
            let mut library = open_library(dir)?;
            let pending = library.pending_journals()?;
            if pending.is_empty() {
                println!("No interrupted plans.");
            }
            for journal in pending {
                let progress = output::StderrProgress::new();
                let cancel = archivist_core::interrupt::cancel_on_ctrl_c();
                let finish = |library: &mut Library| {
                    if rollback {
                        library.journal_rollback(&journal.id, &progress, cancel)
                    } else {
                        library.journal_resume(&journal.id, &progress, cancel)
                    }
                };
                let report = match finish(&mut library) {
                    // Recorded on another computer (or by an older version): ask first.
                    Err(archivist_core::Error::JournalForeign { id, host }) => {
                        progress.clear();
                        let question = format!(
                            "Plan {id} was interrupted on {}. {} it on this computer?",
                            host.as_deref().unwrap_or("another computer"),
                            if rollback { "Roll back" } else { "Finish" }
                        );
                        if !confirm(&question)? {
                            println!("Left plan {id} as it is.");
                            continue;
                        }
                        library.journal_adopt(&id)?;
                        finish(&mut library)?
                    }
                    other => other?,
                };
                progress.clear();
                output::print_filing_report(
                    if rollback { "Rolled back" } else { "Resumed" },
                    &report,
                );
            }
        }
    }
    Ok(())
}

/// Tell the user about interrupted plans.
fn warn_pending(library: &Library) -> Result<()> {
    for journal in library.pending_journals()? {
        eprintln!(
            "Plan {} was interrupted ({}). Run `archivist resume` (or `resume --rollback`).",
            journal.id, journal.summary
        );
    }
    for file in library.stray_journals()? {
        eprintln!(
            "Ignoring .archivist/journal/{file}: a copy of an Organize record under another \
             name (left by a sync service). You can delete it."
        );
    }
    Ok(())
}

/// Ask a yes/no question on the terminal (default no).
fn confirm(question: &str) -> Result<bool> {
    use std::io::{BufRead, Write};
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}

/// Split an optional leading library folder off positional `args`, when more than
/// `min_rest` arguments are given and the first is a directory.
fn split_dir(mut args: Vec<String>, min_rest: usize) -> (Option<PathBuf>, Vec<String>) {
    if args.len() > min_rest && Path::new(&args[0]).is_dir() {
        let dir = PathBuf::from(args.remove(0));
        (Some(dir), args)
    } else {
        (None, args)
    }
}

/// `archivist tags …` (see [`Command::Tags`]).
fn tags_command(library: &mut Library, args: &[String], json: bool) -> Result<()> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let tag_id = |library: &Library, uid: &str, group: &str, name: &str| -> Result<i64> {
        library
            .catalog()
            .tag_values(group, Some(name), 50)?
            .into_iter()
            .find(|v| v.name.eq_ignore_ascii_case(name))
            .map(|v| v.id)
            .with_context(|| format!("{} has no {group} tag '{name}'", short(uid)))
    };
    match words.as_slice() {
        [] => {
            let facets = library.facets()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&facets)?);
            } else {
                for f in &facets {
                    let note = match (f.derived, f.folder_level) {
                        (true, _) => " (from the release year)",
                        (_, true) => " (folder level)",
                        _ => "",
                    };
                    println!(
                        "{:<16} {:<18} {:>6} values {:>6} items{note}",
                        f.id, f.label, f.values, f.items
                    );
                }
            }
        }
        ["show", prefix] => {
            let uid = library.catalog().item_resolve_uid(prefix)?;
            let tags = library.catalog().item_tags(&uid)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&tags)?);
            } else if tags.is_empty() {
                println!("{} has no tags", short(&uid));
            } else {
                for t in &tags {
                    println!("{:<16} {}  ({})", t.facet, t.name, t.source);
                }
            }
        }
        ["add", prefix, group, name @ ..] if !name.is_empty() => {
            let uid = library.catalog().item_resolve_uid(prefix)?;
            let tag = library.item_tag_add(&uid, group, &name.join(" "))?;
            println!("Tagged {} {group} '{}'", short(&uid), tag.name);
        }
        ["remove", prefix, group, name @ ..] if !name.is_empty() => {
            let uid = library.catalog().item_resolve_uid(prefix)?;
            let name = name.join(" ");
            let id = tag_id(library, &uid, group, &name)?;
            library.catalog_mut().item_tag_remove(&uid, id)?;
            println!("Removed {group} '{name}' from {}", short(&uid));
        }
        ["remove-source", source] => {
            let n = library.catalog_mut().tags_remove_source(source)?;
            println!("Removed {n} tags from {source}");
        }
        ["group-add", label @ ..] if !label.is_empty() => {
            let facet = library.catalog_mut().facet_add(&label.join(" "))?;
            println!("Added the tag group {} ({})", facet.label, facet.id);
        }
        ["group-remove", id] => {
            let n = library.facet_remove(id)?;
            println!("Removed the tag group {id} ({n} items had tags in it)");
        }
        ["refresh"] => {
            let report = library.tags_refresh()?;
            println!(
                "{} tags added, {} dropped on {} items",
                report.added, report.removed, report.items
            );
        }
        _ => anyhow::bail!(
            "usage: archivist tags [dir] [show <uid> | add <uid> <group> <name> | \
             remove <uid> <group> <name> | remove-source <source> | group-add <label> | \
             group-remove <id> | refresh]"
        ),
    }
    Ok(())
}

fn short(uid: &str) -> &str {
    uid.get(..8).unwrap_or(uid)
}

/// A node by id or by its path of names (`D&D/5e`).
fn node_ref(library: &Library, text: &str) -> Result<i64> {
    if let Ok(id) = text.parse::<i64>() {
        return Ok(id);
    }
    let names: Vec<&str> = text.split('/').collect();
    library
        .catalog()
        .node_resolve_path(&names)?
        .and_then(|place| place.last().copied())
        .with_context(|| format!("no node {text}"))
}

fn node_command(library: &mut Library, args: &[String]) -> Result<()> {
    let usage = "usage: archivist node [dir] rename <node> <name> | merge <into> <node>… | \
                 confirm <node> | reject <node> | alias <node> <alias>";
    let Some((action, rest)) = args.split_first() else {
        anyhow::bail!(usage);
    };
    match (action.as_str(), rest) {
        ("rename", [node, name]) => {
            let id = node_ref(library, node)?;
            library.catalog_mut().node_rename(id, name)?;
            println!("Renamed {node} to {name}");
        }
        ("merge", [into, sources @ ..]) if !sources.is_empty() => {
            let into_id = node_ref(library, into)?;
            let ids = sources
                .iter()
                .map(|s| node_ref(library, s))
                .collect::<Result<Vec<_>>>()?;
            library.catalog_mut().node_merge(&ids, into_id)?;
            println!("Merged {} into {into}", sources.join(", "));
        }
        ("confirm", nodes) if !nodes.is_empty() => {
            for node in nodes {
                let id = node_ref(library, node)?;
                library.catalog_mut().node_confirm(id)?;
                println!("Confirmed {node}");
            }
        }
        ("reject", nodes) if !nodes.is_empty() => {
            for node in nodes {
                let id = node_ref(library, node)?;
                let affected = library.catalog_mut().node_reject(id)?;
                println!("Rejected {node} ({affected} items back in the inbox)");
            }
        }
        ("alias", [node, alias]) => {
            let id = node_ref(library, node)?;
            library.catalog_mut().alias_add(id, alias)?;
            println!("Added alias {alias} to {node}");
        }
        _ => anyhow::bail!(usage),
    }
    Ok(())
}

const PROVIDER_ACTIONS: &[&str] = &[
    "list",
    "approve",
    "revoke",
    "set-key",
    "set-login",
    "clear-key",
    "auto",
    "run",
];

fn providers_command(
    mut args: Vec<String>,
    yes: bool,
    all: bool,
    refresh: bool,
    json: bool,
) -> Result<()> {
    let usage = "usage: archivist providers [dir] [list | approve <id> | revoke <id> | \
                 set-key <id> | set-login <id> <user> | clear-key <id> | auto on|off | \
                 run [uid…] [--all] [--refresh]]";
    let is_action = |a: &String| PROVIDER_ACTIONS.contains(&a.as_str());
    let dir = match args.first() {
        Some(first) if !is_action(first) => Some(PathBuf::from(args.remove(0))),
        _ => None,
    };
    let action = if args.is_empty() {
        "list".to_owned()
    } else {
        args.remove(0)
    };
    let mut library = open_library(dir)?;
    let find = |library: &Library, id: &str| -> Result<providers::ProviderInfo> {
        providers::configured(library)?
            .into_iter()
            .find(|p| p.id == id)
            .with_context(|| format!("no provider '{id}' in library.toml"))
    };
    match (action.as_str(), args.as_slice()) {
        ("list", []) => {
            let list = providers::configured(&library)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                output::print_providers(&list, providers::auto(&library));
            }
        }
        ("approve", [id]) => {
            let info = find(&library, id)?;
            if let Some(error) = &info.error {
                anyhow::bail!("provider '{id}' is invalid: {error}");
            }
            if info.approved {
                println!("'{id}' is already approved on this computer.");
                return Ok(());
            }
            println!("{}", info.summary);
            if !yes && !confirm(&format!("Allow '{id}' to run on this computer?"))? {
                println!("Not approved.");
                return Ok(());
            }
            providers::approve(&library, id, &info.config_hash)?;
            println!("Approved '{id}' on this computer (until its configuration changes).");
        }
        ("revoke", [id]) => {
            if providers::revoke(&library, id)? {
                println!("'{id}' no longer runs on this computer.");
            } else {
                println!("'{id}' was not approved on this computer.");
            }
        }
        ("auto", [switch]) => {
            let on = match switch.as_str() {
                "on" => true,
                "off" => false,
                _ => anyhow::bail!(usage),
            };
            let env = archivist_core::ProviderEnv::system()?;
            let id = library.config().id.clone();
            providers::set_auto_here(library.root(), &id, &env, on)?;
            println!(
                "{}",
                if on {
                    "Approved providers now run after each scan on this computer."
                } else {
                    "Providers no longer run after scans on this computer."
                }
            );
        }
        ("set-key" | "clear-key", [id]) => {
            let info = find(&library, id)?;
            let (Some(endpoint), Some(origin)) = (&info.endpoint, &info.key_for) else {
                anyhow::bail!("provider '{id}' does not use a key");
            };
            if action == "clear-key" {
                providers::clear_key(endpoint)?;
                println!("Removed the API key for {origin}.");
                return Ok(());
            }
            let key = read_secret(&format!("API key for {origin} (only ever sent there): "))?;
            providers::set_key(endpoint, &key)?;
            println!("Saved the API key for {origin} in the system keychain.");
        }
        ("set-login", [id, user]) => {
            let info = find(&library, id)?;
            let (Some(endpoint), Some(origin)) = (&info.endpoint, &info.key_for) else {
                anyhow::bail!("provider '{id}' does not use a login");
            };
            let password = read_secret(&format!(
                "Password of {user} at {origin} (only ever sent there): "
            ))?;
            providers::set_login(endpoint, user, &password)?;
            println!("Saved the login for {origin} in the system keychain.");
        }
        ("run", uids) => {
            let scope = if all {
                ProviderScope::All
            } else if uids.is_empty() {
                ProviderScope::Inbox
            } else {
                ProviderScope::Items(
                    uids.iter()
                        .map(|u| library.catalog().item_resolve_uid(u))
                        .collect::<archivist_core::Result<_>>()?,
                )
            };
            let progress = output::StderrProgress::new();
            // TODO: wire Ctrl-C to this flag.
            let cancel = archivist_core::interrupt::cancel_on_ctrl_c();
            let env = archivist_core::ProviderEnv::system()?;
            let options = archivist_core::ProviderOptions { refresh };
            let report =
                library.providers_run_options(&env, &scope, &options, &progress, cancel)?;
            progress.clear();
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                output::print_provider_report(&report);
            }
        }
        _ => anyhow::bail!(usage),
    }
    Ok(())
}

/// A secret from the terminal without echo, or a line from piped stdin.
fn read_secret(prompt: &str) -> Result<String> {
    use std::io::{BufRead, IsTerminal};
    let secret = if std::io::stdin().is_terminal() {
        rpassword::prompt_password(prompt)?
    } else {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        line
    };
    let secret = secret.trim().to_owned();
    if secret.is_empty() {
        anyhow::bail!("no key given");
    }
    Ok(secret)
}
