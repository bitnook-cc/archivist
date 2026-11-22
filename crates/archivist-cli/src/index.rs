//! `archivist index`, `archivist search` and `archivist page`: search inside books
//! (`docs/indexing.md`). All three use the read-only library handle, so they work while
//! the app has the library open; `index` also takes the index lock.

use crate::output::{self, StderrProgress};
use anyhow::{bail, Context, Result};
use archivist_core::{
    index::{self, IndexPhase, IndexProgress, IndexSink, SearchOptions, Switch, TextIndex, Worker},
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
    pub json: bool,
}

/// `archivist index [dir] [--status] [--on|--off]`.
pub fn index_command(library: &ReadOnlyLibrary, args: &IndexArgs) -> Result<()> {
    let (id, root) = (library.id(), library.root());
    let mut switch = index::switch(id, root);
    if args.on || args.off {
        switch = Switch {
            enabled: args.on,
            ..switch
        };
        index::set_switch(id, root, switch)?;
        if args.off {
            println!(
                "Indexing is off for this library on this computer (the index is kept; \
                 `archivist index --on` turns it on again)."
            );
            return Ok(());
        }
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
    let mut writer = TextIndex::open_writer(library)?;
    let progress = StderrProgress::new();
    let cancel = archivist_core::interrupt::cancel_on_ctrl_c();
    let report = Worker::new(library, &mut writer, renderer.as_ref()).run(&progress, cancel)?;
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
        "Indexed:  {} of {} PDFs ({} pages, {})",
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
