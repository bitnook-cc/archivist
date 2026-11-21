use anyhow::{Context, Result};
use archivist_core::{Library, Preset};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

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
            let start = match dir {
                Some(dir) => dir,
                None => std::env::current_dir()?,
            };
            let root = Library::find(&start)
                .with_context(|| format!("{} is not inside a library", start.display()))?;
            let library = Library::open(root)?;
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
    }
    Ok(())
}
