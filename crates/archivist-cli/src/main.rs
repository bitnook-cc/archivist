mod output;

use anyhow::{Context, Result};
use archivist_core::{ItemFilter, Library, Preset};
use clap::{Parser, Subcommand};
use std::{path::PathBuf, sync::atomic::AtomicBool, time::Instant};

/// Organize document libraries (comics, TTRPGs, books, …).
#[derive(Parser)]
#[command(name = "archivist", version = archivist_core::VERSION)]
struct Cli {
    #[command(subcommand)]
    command: Command,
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
        /// Only items with this status (inbox, proposed, filed).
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
}

/// Open the library enclosing `dir` (or the current directory).
fn open_library(dir: Option<PathBuf>) -> Result<Library> {
    let start = match dir {
        Some(dir) => dir,
        None => std::env::current_dir()?,
    };
    let root = Library::find(&start)
        .with_context(|| format!("{} is not inside a library", start.display()))?;
    Ok(Library::open(root)?)
}

fn main() -> Result<()> {
    match Cli::parse().command {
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
            println!(
                "Created {} library '{}' in {}",
                library.config().kind,
                library.config().name,
                library.root().display()
            );
        }
        Command::Info { dir, json } => {
            let library = open_library(dir)?;
            let config = library.config();
            if json {
                println!("{}", serde_json::to_string_pretty(config)?);
            } else {
                println!("Name:     {}", config.name);
                println!("Type:     {}", config.kind);
                println!("Root:     {}", library.root().display());
                println!("Levels:   {}", config.schema.levels.join(" › "));
                println!("Template: {}", config.schema.template);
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
            let cancel = AtomicBool::new(false);
            let report = library.scan(&progress, &cancel)?;
            progress.clear();
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                output::print_scan_report(&report, started.elapsed());
            }
        }
        Command::Ls {
            dir,
            search,
            status,
            limit,
            json,
        } => {
            let library = open_library(dir)?;
            let filter = ItemFilter {
                text: search,
                status,
                node: None,
            };
            let mut items = Vec::new();
            let mut cursor = None;
            let mut more = false;
            while items.len() < limit {
                let page =
                    library
                        .catalog()
                        .items_query(&filter, cursor.as_ref(), limit - items.len())?;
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
            let library = open_library(dir)?;
            let groups = library.catalog().duplicates()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&groups)?);
            } else {
                output::print_duplicates(&groups);
            }
        }
        Command::Stats { dir, json } => {
            let library = open_library(dir)?;
            let stats = library.catalog().stats()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&stats)?);
            } else {
                output::print_stats(&stats);
            }
        }
    }
    Ok(())
}
