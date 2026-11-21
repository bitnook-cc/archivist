mod output;

use anyhow::{Context, Result};
use archivist_core::{ItemFilter, Library, PlanScope, Preset, SuggestionFilter, HIGH_CONFIDENCE};
use clap::{Parser, Subcommand};
use std::{
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Instant,
};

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
    Assign {
        /// Optional library folder, the item uid (or prefix) and the path of names.
        args: Vec<String>,
        /// Extra fields, `key=value` (repeatable).
        #[arg(long = "field")]
        fields: Vec<String>,
    },
    /// Edit the ontology: `node [dir] rename <node> <name>`, `merge <into> <node>…`,
    /// `confirm <node>`, `reject <node>`, `move <node> <parent|->`, `alias <node> <alias>`.
    /// A node is its id (see `tree --ids`) or its path of names (`D&D/5e`).
    Node {
        /// Optional library folder, the action and its arguments.
        args: Vec<String>,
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
    /// Finish (or with --rollback, reverse) interrupted plans.
    Resume {
        /// Any folder inside the library (defaults to the current directory).
        dir: Option<PathBuf>,
        /// Reverse the interrupted plans instead of finishing them.
        #[arg(long)]
        rollback: bool,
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
    quiet_broken_pipe();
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
                ..ItemFilter::default()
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
        Command::Analyze { dir, json } => {
            let mut library = open_library(dir)?;
            let started = Instant::now();
            let progress = output::StderrProgress::new();
            // TODO: wire Ctrl-C to this flag.
            let cancel = AtomicBool::new(false);
            let report = library.analyze(&progress, &cancel)?;
            progress.clear();
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                output::print_analyze_report(&report, started.elapsed());
            }
        }
        Command::Tree { dir, ids, json } => {
            let library = open_library(dir)?;
            let tree = library.catalog().ontology_tree()?;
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
            let library = open_library(dir)?;
            let filter = SuggestionFilter {
                min_confidence: min,
                max_confidence: max,
            };
            let mut suggestions = Vec::new();
            let mut cursor = None;
            let mut more = false;
            while suggestions.len() < limit {
                let page = library.catalog().suggestions_list(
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
        Command::Assign { args, fields } => {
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
            let leaf = library.item_assign_path(&uid, &names, map)?;
            let shown = match leaf {
                Some(leaf) => library
                    .catalog()
                    .node_path(leaf)?
                    .iter()
                    .map(|n| n.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" › "),
                None => "(nowhere)".to_owned(),
            };
            println!("Assigned {} to {shown}", short(&uid));
        }
        Command::Node { args } => {
            let (dir, rest) = split_dir(args, 2);
            let mut library = open_library(dir)?;
            node_command(&mut library, &rest)?;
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
            let cancel = AtomicBool::new(false);
            let report = library.apply(&plan, &progress, &cancel)?;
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
            let report = library.undo(&id, &progress, &AtomicBool::new(false))?;
            progress.clear();
            output::print_filing_report("Undid", &report);
        }
        Command::History { dir, json } => {
            let library = open_library(dir)?;
            let history = library.history_list()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&history)?);
            } else {
                output::print_history(&history);
            }
        }
        Command::Resume { dir, rollback } => {
            let mut library = open_library(dir)?;
            let pending = library.pending_journals()?;
            if pending.is_empty() {
                println!("No interrupted plans.");
            }
            for journal in pending {
                let progress = output::StderrProgress::new();
                let cancel = AtomicBool::new(false);
                let report = if rollback {
                    library.journal_rollback(&journal.id, &progress, &cancel)?
                } else {
                    library.journal_resume(&journal.id, &progress, &cancel)?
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
        .with_context(|| format!("no node {text}"))
}

fn node_command(library: &mut Library, args: &[String]) -> Result<()> {
    let usage = "usage: archivist node [dir] rename <node> <name> | merge <into> <node>… | \
                 confirm <node> | reject <node> | move <node> <parent|-> | alias <node> <alias>";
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
        ("move", [node, parent]) => {
            let id = node_ref(library, node)?;
            let parent_id = match parent.as_str() {
                "-" | "" => None,
                p => Some(node_ref(library, p)?),
            };
            library.catalog_mut().node_move(id, parent_id)?;
            println!("Moved {node} under {parent}");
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
