//! `archivist index`, `archivist search` and `archivist page`: search inside books
//! (`docs/indexing.md`). All three use the read-only library handle, so they work while
//! the app has the library open; `index` also takes the index lock.

use crate::output::{self, StderrProgress};
use anyhow::{bail, Context, Result};
use archivist_core::{
    index::{
        self, manage, IndexPhase, IndexProgress, IndexSink, SearchOptions, Switch, TextIndex,
        Worker,
    },
    ContentFilter, ItemFilter, ReadOnlyLibrary, RenderConfig,
};

impl IndexSink for StderrProgress {
    fn progress(&self, update: IndexProgress) {
        let counts = match update.phase {
            IndexPhase::Reconciling => "checking  catalog".to_owned(),
            IndexPhase::Reading => format!(
                "reading   {}/{} ({} pages)",
                update.done, update.total, update.pages
            ),
            IndexPhase::Done => format!("done      {} pages", update.pages),
        };
        let finished = update.phase == IndexPhase::Done;
        self.show(&counts, update.current_path.as_deref(), finished);
    }
}

/// What `archivist index` was asked to do.
pub struct IndexArgs {
    pub status: bool,
    pub on: bool,
    pub off: bool,
    pub delete: bool,
    pub estimate: bool,
    pub purge_unused: bool,
    pub json: bool,
}

/// Explain an index that is being written elsewhere.
fn busy(e: archivist_core::Error) -> anyhow::Error {
    match e {
        archivist_core::Error::IndexBusy(_) => anyhow::anyhow!(
            "this library is being indexed right now (by the app or another command); \
             try again later"
        ),
        e => e.into(),
    }
}

/// `archivist index [dir] [--status|--estimate|--purge-unused] [--on|--off [--delete]]`.
pub fn index_command(library: &ReadOnlyLibrary, args: &IndexArgs) -> Result<()> {
    let (id, root) = (library.id(), library.root());
    // Using the index keeps it from the 90-day rule.
    let _ = manage::touch(id, root);
    let mut switch = index::switch(id, root);
    if args.off {
        let freed = manage::turn_off(id, root, args.delete).map_err(busy)?;
        if args.delete {
            println!(
                "Indexing is off for this library on this computer and its index is deleted \
                 ({} freed).",
                output::human_bytes(freed)
            );
        } else {
            println!(
                "Indexing is off for this library on this computer (the index is kept; \
                 `archivist index --on` turns it on again, `--off --delete` deletes it)."
            );
        }
        return Ok(());
    }
    if args.on {
        switch = Switch {
            enabled: true,
            prompt_dismissed: true,
        };
        index::set_switch(id, root, switch)?;
    }
    if args.estimate {
        let estimate = manage::estimate(library)?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&estimate)?);
        } else {
            print_estimate(library, &estimate);
        }
        return Ok(());
    }
    if args.purge_unused {
        let purged = manage::purge_unused(library).map_err(busy)?;
        if args.json {
            println!("{}", serde_json::json!({ "purged": purged }));
        } else {
            println!("Removed the text of {purged} files no longer in this library.");
        }
        return Ok(());
    }
    if args.status {
        let status = index::status(library)?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&status)?);
        } else {
            print_status(&status);
        }
        return Ok(());
    }
    if !switch.enabled {
        bail!(
            "indexing is off for this library on this computer; `archivist index --on` turns \
             it on and indexes"
        );
    }
    let renderer = RenderConfig::from_env().filter(RenderConfig::is_available);
    let mut writer = TextIndex::open_writer(library).map_err(busy)?;
    let progress = StderrProgress::new();
    let cancel = archivist_core::interrupt::cancel_on_ctrl_c();
    let started = std::time::Instant::now();
    let report = Worker::new(library, &mut writer, renderer.as_ref()).run(&progress, cancel)?;
    // This computer's reading speed refines the estimate.
    let _ = manage::record_speed(&writer, report.pages, started.elapsed());
    drop(writer);
    let _ = manage::touch(id, root);
    progress.clear();
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    println!(
        "{} files indexed ({} pages), {} waiting",
        report.indexed, report.pages, report.queued
    );
    let notes = [
        (
            report.not_local,
            "online-only right now (indexed once on this computer)",
        ),
        (report.changed, "changed since the last scan (scan again)"),
        (
            report.timed_out,
            "ran out of time (tried again with more time)",
        ),
        (
            report.declined,
            "have no readable text (encrypted, damaged or too large)",
        ),
        (report.crashed, "stopped the PDF helper (not tried again)"),
        (report.orphaned, "no longer in the library (kept 30 days)"),
        (report.purged, "removed after 30 days"),
    ];
    for (n, what) in notes {
        if n > 0 {
            println!("  {n} {what}");
        }
    }
    if report.waiting_for_renderer > 0 {
        match &report.renderer_error {
            Some(e) => println!("  {} PDFs wait: the PDF helper could not run ({e})", report.waiting_for_renderer),
            None => println!(
                "  {} PDFs wait for the PDF helper (set ARCHIVIST_PDFIUM and ARCHIVIST_RENDER_HELPER)",
                report.waiting_for_renderer
            ),
        }
    }
    if report.cancelled {
        println!("  stopped early; run it again to continue");
    }
    Ok(())
}

fn print_estimate(library: &ReadOnlyLibrary, e: &manage::Estimate) {
    if e.files == 0 {
        println!("No PDFs or EPUBs on this computer to index.");
    } else {
        println!(
            "About {} pages in {} files: up to {} and roughly {} minute{}.",
            e.pages,
            e.files,
            output::human_bytes(e.bytes),
            e.minutes,
            if e.minutes == 1 { "" } else { "s" }
        );
        println!(
            "  page counts known for {} files, the rest estimated from their size",
            e.pages_known
        );
        if e.measured {
            println!("  figures per page measured on this computer");
        }
    }
    if e.online_only > 0 {
        println!(
            "  {} files are online-only (indexed once they are on this computer)",
            e.online_only
        );
    }
    let switch = index::switch(library.id(), library.root());
    println!(
        "Indexing is {} for this library on this computer.",
        if switch.enabled { "on" } else { "off" }
    );
}

/// `archivist index --list | --delete-all | --delete-old`: every index on this
/// computer (no library needed).
pub fn indexes_command(list: bool, delete_all: bool, delete_old: bool, json: bool) -> Result<()> {
    let indexes = manage::Indexes::user()?;
    if delete_all {
        let report = indexes.delete_all();
        if json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!(
                "Deleted {} search indexes ({} freed).",
                report.deleted,
                output::human_bytes(report.bytes)
            );
            for folder in &report.busy {
                println!("  {folder} is in use right now; try again later");
            }
        }
        return Ok(());
    }
    if delete_old {
        let deleted = indexes.delete_unused(manage::UNUSED_AFTER, None);
        if json {
            println!("{}", serde_json::to_string_pretty(&deleted)?);
        } else {
            println!(
                "Deleted {} indexes of libraries not opened for 90 days.",
                deleted.len()
            );
        }
        return Ok(());
    }
    debug_assert!(list);
    let entries = indexes.list();
    if json {
        println!("{}", serde_json::to_string_pretty(&entries)?);
        return Ok(());
    }
    if entries.is_empty() {
        println!("No search indexes on this computer.");
        return Ok(());
    }
    for e in &entries {
        let name = e.name.as_deref().unwrap_or("(unknown library)");
        let opened = e
            .last_opened
            .map(|t| {
                archivist_core::iso_utc(t)
                    .chars()
                    .take(10)
                    .collect::<String>()
            })
            .unwrap_or_else(|| "never".into());
        println!(
            "{:>10}  {name}{}  · last opened {opened}{}",
            output::human_bytes(e.bytes),
            if e.enabled { "" } else { " (indexing off)" },
            if e.root_exists { "" } else { " · folder gone" }
        );
        if let Some(root) = &e.root {
            println!("            {root}");
        }
    }
    println!(
        "{:>10}  in {}",
        output::human_bytes(indexes.total_bytes()),
        indexes.base().display()
    );
    Ok(())
}

fn print_status(status: &index::IndexStatus) {
    println!("Indexing: {}", if status.enabled { "on" } else { "off" });
    if let Some(folder) = &status.folder {
        println!("Folder:   {}", folder.display());
    }
    if let Some(root) = &status.copy_of {
        println!("Note:     this library is a copy of the one at {root}; it has its own index");
    }
    if !status.exists {
        println!("No index on this computer yet.");
        return;
    }
    println!(
        "Indexed:  {} of {} files ({} pages, {})",
        status.indexed,
        status.eligible,
        status.pages,
        output::human_bytes(status.bytes)
    );
    println!(
        "Waiting:  {} ({} until a new scan)",
        status.queued, status.deferred
    );
    if status.online_only_waiting > 0 {
        println!(
            "Online-only: {} files wait until they are on this computer",
            status.online_only_waiting
        );
    }
    for (result, n) in &status.outcomes {
        println!("No text:  {n} {result}");
    }
    if status.orphans > 0 {
        println!(
            "Unused:   {} files no longer in the library (kept 30 days)",
            status.orphans
        );
    }
}

/// Filters of `archivist search`.
pub struct SearchArgs {
    pub query: String,
    pub place: Option<String>,
    pub tags: Vec<String>,
    pub types: Vec<String>,
    pub reading: Option<String>,
    pub status: Option<String>,
    pub item: Option<String>,
    pub books: usize,
    pub pages: usize,
    pub json: bool,
}

/// `archivist search [dir] <query> [filters]`.
pub fn search_command(library: &ReadOnlyLibrary, args: SearchArgs) -> Result<()> {
    let mut filter = ContentFilter {
        items: ItemFilter {
            status: args.status,
            formats: args.types.iter().map(|t| t.to_uppercase()).collect(),
            ..ItemFilter::default()
        },
        reading: args.reading,
        ..ContentFilter::default()
    };
    if let Some(place) = &args.place {
        let names: Vec<&str> = place.split('/').filter(|n| !n.trim().is_empty()).collect();
        filter.items.node = Some(
            library
                .node_resolve_path(&names)?
                .with_context(|| format!("no place {place} in this library"))?,
        );
    }
    for tag in &args.tags {
        let (group, name) = tag
            .split_once('=')
            .or_else(|| tag.split_once(':'))
            .with_context(|| format!("give tags as group=name (e.g. genre=Horror), not {tag}"))?;
        let id = library
            .node_find(group.trim(), None, name.trim())?
            .with_context(|| format!("no tag {name} in group {group}"))?;
        filter.items.tags.push(id);
    }
    if let Some(item) = &args.item {
        filter.item_uids.push(item.clone());
    }
    let reader = index::open_for_search(library)?;
    let _ = manage::touch(library.id(), library.root());
    let results = index::search(
        library,
        &reader,
        &args.query,
        &SearchOptions {
            filter,
            books: args.books,
            pages_per_book: args.pages,
        },
    )?;
    if args.json {
        // What the app's "Inside books" gets, plus whether files are still being read.
        let mut out = serde_json::to_value(&results)?;
        out["indexing"] = indexing_note(library)?;
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    for c in &results.corrections {
        println!("(searched for \"{}\" instead of \"{}\")", c.to, c.from);
    }
    if results.books.is_empty() {
        println!("Nothing found for {}.", results.query);
        return Ok(());
    }
    for book in &results.books {
        let place = if book.place.is_empty() {
            String::new()
        } else {
            format!(" · {}", book.place.join(" › "))
        };
        println!(
            "{}{place}  [{}]",
            book.title,
            &book.item_uid[..book.item_uid.len().min(8)]
        );
        for page in &book.pages {
            let label = place_label(&page.citation);
            let place = page.path.as_deref().unwrap_or(if page.online_only {
                "online-only"
            } else {
                "not on this computer"
            });
            let matches = match page.matches {
                1 => "1 match".to_owned(),
                n => format!("{n} matches"),
            };
            println!("  {label} · {matches} · {place}");
            if let Some(heading) = &page.heading {
                println!("    {heading}");
            }
            println!("    {}", page.snippet);
            println!("    {}", page.citation.cite);
        }
        if book.more_pages {
            println!("  … more in this book (--item {})", book.item_uid);
        }
    }
    if results.more_books {
        println!("(more books; raise --books to see them)");
    }
    Ok(())
}

/// `{ indexed, eligible }` while some files still wait for their text (files with no
/// readable text count as done), else `null`: the results are partial.
fn indexing_note(library: &ReadOnlyLibrary) -> Result<serde_json::Value> {
    let status = index::status(library)?;
    let settled = status.indexed + status.outcomes.values().sum::<u64>();
    Ok(if !status.exists || settled < status.eligible {
        serde_json::json!({ "indexed": status.indexed, "eligible": status.eligible })
    } else {
        serde_json::Value::Null
    })
}

/// "p. 195 (page 197)", "page 3", or "spine 4, character 1830" for an EPUB section.
fn place_label(citation: &index::Citation) -> String {
    match (citation.at.page, citation.at.spine, &citation.label) {
        (Some(page), _, Some(label)) => format!("p. {label} (page {})", page + 1),
        (Some(page), _, None) => format!("page {}", page + 1),
        (None, Some(spine), _) => format!(
            "spine {spine}, character {}",
            citation.at.offset.unwrap_or(0)
        ),
        (None, None, _) => "page 1".to_owned(),
    }
}

/// `archivist page [dir] <hash> <place>`: the stored text of one page (0-based physical
/// index, as in citations: `12` or `p=12`) or of the EPUB / text section holding a
/// place (`spine=4&char=1830`).
pub fn page_command(library: &ReadOnlyLibrary, hash: &str, place: &str, json: bool) -> Result<()> {
    let hash = library.resolve_hash(hash.split('#').next().unwrap_or(hash))?;
    let at = match place.parse::<u32>() {
        Ok(n) => index::Locator::page(n),
        Err(_) => index::parse_citation(&format!("#{place}"))
            .map(|(_, at)| at)
            .with_context(|| {
                format!("{place} is not a page index (0-based) or spine=S&char=OFFSET")
            })?,
    };
    let reader = index::open_for_search(library)?;
    let Some(text) = index::page(library, &reader, &hash, at)? else {
        bail!("no stored text for {place} of {hash}");
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&text)?);
    } else {
        if let Some(heading) = &text.heading {
            println!("{heading}");
        }
        println!("{}\n", text.citation.cite);
        println!("{}", text.text);
    }
    Ok(())
}
