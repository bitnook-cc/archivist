//! EPUB and plain-text / HTML files as search sections (`docs/indexing.md` §3, §6.3).
//!
//! Each spine document of an EPUB (a plain-text or HTML file is one "spine document")
//! is cut at block boundaries (paragraphs, headings, list items, table rows…) into
//! sections of at most [`SECTION_CHARS`] characters; an `h1` or `h2` heading starts a
//! new section. A section records its spine index and the range it covers in that
//! spine document's **text content**: the text and CDATA nodes under `<body>` in
//! document order, without what the reader never shows (`script`, `style`, and the
//! elements the reader's sanitiser drops with their content, `noscript`, `form`, …).
//! That is the text the reader's `textNodes` (`app/src/screens/reader/find.ts`) and
//! foliate's search walk, so the reader can go to a citation's offset. Offsets count
//! UTF-16 code units, as JavaScript strings do. A block longer than a section is cut
//! at whitespace.
//!
//! Headings `h1`–`h3` give each section its heading path ("Combat › Grappling") and
//! make the outline. The section's text is cleaned with [`clean::clean_section`].
//!
//! EPUBs are read in this process from an already opened file
//! ([`crate::cloud::open_local`]), with the reader's limits: at most
//! [`crate::reader::MAX_EPUB_BYTES`], the ZIP directory limits of
//! [`crate::extract::open_zip_file`], at most [`MAX_SPINE`] spine items and
//! [`MAX_DOC_BYTES`] per spine document. A spine document listed in
//! `META-INF/encryption.xml` (DRM) declines the book.

use super::clean;
use crate::extract::{xml, ReadError};
use quick_xml::events::Event;
use std::{
    fs::File,
    io::Read,
    sync::atomic::{AtomicBool, Ordering},
};

/// Most characters of one section (§3).
pub const SECTION_CHARS: usize = 8_000;
/// Most spine items looked at.
pub const MAX_SPINE: usize = 10_000;
/// Largest spine document (or plain-text / HTML file) read, uncompressed.
pub const MAX_DOC_BYTES: u64 = 32 * 1024 * 1024;
/// Most sections of one book (the engine's unit numbers).
pub const MAX_SECTIONS: usize = super::fts::MAX_UNITS as usize;

/// One section of a book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// Spine index (0 for a plain-text or HTML file).
    pub spine: u32,
    /// `[char_from, char_to)` in the spine document's text content, UTF-16 units.
    pub char_from: u32,
    pub char_to: u32,
    /// Cleaned text (blocks on their own lines).
    pub text: String,
    /// Heading path at the start of the section.
    pub heading: Option<String>,
    pub quality_ok: bool,
}

/// A book's sections and outline.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sections {
    pub sections: Vec<Section>,
    /// `(level, title, section)`: the `h1`–`h3` headings in order.
    pub outline: Vec<(u32, String, Option<u32>)>,
    /// The book's language (`dc:language`), when it says.
    pub lang: Option<String>,
}

/// A block of a spine document: its raw text and where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// Start in the document's text content (UTF-16 units).
    pub from: u32,
    /// The block's text nodes, concatenated, as in the document.
    pub raw: String,
    /// `h1` … `h6`.
    pub heading: Option<u8>,
    /// Inside `<pre>`: line breaks are kept.
    pub pre: bool,
    /// Byte positions in `raw` of `<br>`s (shown as breaks, not text content).
    pub breaks: Vec<usize>,
}

impl Block {
    fn to(&self) -> u32 {
        self.from + utf16_len(&self.raw)
    }

    /// The block's text as shown: whitespace collapsed (line breaks kept in `pre`).
    fn shown(&self) -> String {
        let mut raw = self.raw.clone();
        for &at in self.breaks.iter().rev() {
            if raw.is_char_boundary(at) {
                raw.insert(at, '\n');
            }
        }
        if self.pre {
            raw.trim().to_owned()
        } else {
            raw.split_whitespace().collect::<Vec<_>>().join(" ")
        }
    }
}

fn utf16_len(s: &str) -> u32 {
    u32::try_from(s.encode_utf16().count()).unwrap_or(u32::MAX)
}

/// Elements that start or end a block.
const BLOCKS: &[&str] = &[
    "p",
    "div",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "li",
    "ul",
    "ol",
    "dl",
    "dt",
    "dd",
    "blockquote",
    "pre",
    "table",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "td",
    "th",
    "caption",
    "section",
    "article",
    "aside",
    "header",
    "footer",
    "nav",
    "main",
    "figure",
    "figcaption",
    "hr",
    "address",
    "details",
    "summary",
    "body",
    "center",
    "fieldset",
    "legend",
];
/// Elements whose text the reader never shows: not part of the text content.
const HIDDEN: &[&str] = &[
    "script",
    "style",
    "noscript",
    "template",
    "iframe",
    "frame",
    "frameset",
    "object",
    "embed",
    "applet",
    "param",
    "form",
    "input",
    "button",
    "select",
    "textarea",
    "base",
    "portal",
    "xmp",
    "plaintext",
    "noembed",
    "noframes",
    "listing",
    "canvas",
    "slot",
    "isindex",
    "keygen",
    "head",
    "title",
];

fn local(name: &[u8]) -> String {
    let name = String::from_utf8_lossy(name);
    name.rsplit(':')
        .next()
        .unwrap_or(&name)
        .to_ascii_lowercase()
}

/// A few HTML named entities books use without declaring them.
fn html_entity(name: &str) -> Option<&'static str> {
    Some(match name {
        "nbsp" => "\u{a0}",
        "shy" => "\u{ad}",
        "mdash" => "—",
        "ndash" => "–",
        "hellip" => "…",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "laquo" => "«",
        "raquo" => "»",
        "copy" => "©",
        "reg" => "®",
        "trade" => "™",
        "times" => "×",
        "middot" => "·",
        "bull" => "•",
        "deg" => "°",
        "eacute" => "é",
        "egrave" => "è",
        "aacute" => "á",
        "agrave" => "à",
        "ouml" => "ö",
        "uuml" => "ü",
        "auml" => "ä",
        "szlig" => "ß",
        _ => return None,
    })
}

/// The blocks of one (X)HTML document, in order. Lenient: unclosed and mismatched tags
/// are taken as they come; a document that stops parsing keeps the blocks read so far.
pub fn document_blocks(markup: &str) -> Vec<Block> {
    // XML parsers report line ends as `\n` (the DOM's text has no `\r`).
    let markup = markup.replace("\r\n", "\n").replace('\r', "\n");
    let has_body = {
        let lower = markup.to_ascii_lowercase();
        lower.contains("<body") || lower.contains(":body")
    };
    let mut reader = quick_xml::Reader::from_str(&markup);
    {
        let config = reader.config_mut();
        config.check_end_names = false;
        config.allow_unmatched_ends = true;
        config.check_comments = false;
    }
    let mut blocks: Vec<Block> = Vec::new();
    let mut offset = 0u32;
    let mut current = Block {
        from: 0,
        raw: String::new(),
        heading: None,
        pre: false,
        breaks: Vec::new(),
    };
    // Open elements (local names), to know where text is.
    let mut open: Vec<String> = Vec::new();
    let mut in_body = !has_body;
    let mut hidden = 0usize;
    let flush = |current: &mut Block, blocks: &mut Vec<Block>, offset: u32| {
        if !current.raw.trim().is_empty() {
            blocks.push(current.clone());
        }
        current.raw.clear();
        current.breaks.clear();
        current.from = offset;
    };
    let heading_of = |open: &[String]| {
        open.iter().rev().find_map(|n| match n.as_str() {
            "h1" => Some(1),
            "h2" => Some(2),
            "h3" => Some(3),
            "h4" => Some(4),
            "h5" => Some(5),
            "h6" => Some(6),
            _ => None,
        })
    };
    let text = |s: &str, current: &mut Block, open: &[String], offset: &mut u32| {
        if current.raw.is_empty() {
            current.from = *offset;
            current.heading = heading_of(open);
            current.pre = open.iter().any(|n| n == "pre");
        }
        current.raw.push_str(s);
        *offset += utf16_len(s);
    };
    while let Ok(event) = reader.read_event() {
        match event {
            Event::Start(start) => {
                let name = local(start.name().as_ref());
                if name == "body" {
                    in_body = true;
                }
                if hidden > 0 || HIDDEN.contains(&name.as_str()) {
                    hidden += 1;
                } else if in_body && BLOCKS.contains(&name.as_str()) {
                    flush(&mut current, &mut blocks, offset);
                }
                open.push(name);
            }
            Event::Empty(start) => {
                let name = local(start.name().as_ref());
                if hidden == 0 && in_body {
                    if BLOCKS.contains(&name.as_str()) {
                        flush(&mut current, &mut blocks, offset);
                    } else if name == "br" && !current.raw.is_empty() {
                        // A line break shows as a break but is not text content.
                        current.breaks.push(current.raw.len());
                    }
                }
            }
            Event::End(end) => {
                let name = local(end.name().as_ref());
                if let Some(at) = open.iter().rposition(|n| *n == name) {
                    for closed in open.drain(at..).collect::<Vec<_>>().iter().rev() {
                        if hidden > 0 {
                            hidden -= 1;
                        } else if in_body && BLOCKS.contains(&closed.as_str()) {
                            flush(&mut current, &mut blocks, offset);
                        }
                        if closed == "body" {
                            in_body = false;
                        }
                    }
                }
            }
            Event::Text(t) => {
                if hidden == 0 && in_body {
                    let decoded = t.decode().map(|c| c.into_owned()).unwrap_or_default();
                    text(&decoded, &mut current, &open, &mut offset);
                }
            }
            Event::CData(t) => {
                if hidden == 0 && in_body {
                    let decoded = t.decode().map(|c| c.into_owned()).unwrap_or_default();
                    text(&decoded, &mut current, &open, &mut offset);
                }
            }
            Event::GeneralRef(reference) => {
                if hidden == 0 && in_body {
                    let resolved = match reference.resolve_char_ref() {
                        Ok(Some(c)) => Some(c.to_string()),
                        _ => reference.decode().ok().and_then(|name| {
                            quick_xml::escape::resolve_predefined_entity(&name)
                                .or_else(|| html_entity(&name))
                                .map(str::to_owned)
                        }),
                    };
                    if let Some(s) = resolved {
                        text(&s, &mut current, &open, &mut offset);
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    flush(&mut current, &mut blocks, offset);
    blocks
}

/// The blocks of a plain-text file: paragraphs at blank lines. Offsets are UTF-16
/// units into the decoded text.
pub fn text_blocks(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut offset = 0u32;
    let mut current = Block {
        from: 0,
        raw: String::new(),
        heading: None,
        pre: false,
        breaks: Vec::new(),
    };
    for line in text.split_inclusive('\n') {
        if line.trim().is_empty() {
            if !current.raw.trim().is_empty() {
                blocks.push(current.clone());
            }
            offset += utf16_len(line);
            current.raw.clear();
            current.from = offset;
            continue;
        }
        if current.raw.is_empty() {
            current.from = offset;
        }
        current.raw.push_str(line);
        offset += utf16_len(line);
    }
    if !current.raw.trim().is_empty() {
        blocks.push(current);
    }
    blocks
}

/// Cut a block longer than [`SECTION_CHARS`] (as shown) at whitespace into pieces that
/// are not, keeping their positions.
fn split_long(block: Block) -> Vec<Block> {
    if block.shown().chars().count() <= SECTION_CHARS {
        return vec![block];
    }
    let mut out = Vec::new();
    let mut from = block.from;
    let mut piece = String::new();
    let mut count = 0usize;
    for word in block.raw.split_inclusive(char::is_whitespace) {
        let n = word.chars().count();
        if count + n > SECTION_CHARS && !piece.trim().is_empty() {
            let len = utf16_len(&piece);
            out.push(Block {
                from,
                raw: std::mem::take(&mut piece),
                heading: block.heading,
                pre: block.pre,
                breaks: Vec::new(),
            });
            from += len;
            count = 0;
        }
        // A single "word" longer than a section is cut by characters.
        if n > SECTION_CHARS {
            for c in word.chars() {
                if count >= SECTION_CHARS {
                    let len = utf16_len(&piece);
                    out.push(Block {
                        from,
                        raw: std::mem::take(&mut piece),
                        heading: block.heading,
                        pre: block.pre,
                        breaks: Vec::new(),
                    });
                    from += len;
                    count = 0;
                }
                piece.push(c);
                count += 1;
            }
            continue;
        }
        piece.push_str(word);
        count += n;
    }
    if !piece.trim().is_empty() {
        out.push(Block {
            from,
            raw: piece,
            heading: block.heading,
            pre: block.pre,
            breaks: Vec::new(),
        });
    }
    out
}

/// Builds sections from the blocks of one spine document after another.
#[derive(Debug, Default)]
pub struct SectionBuilder {
    out: Sections,
    /// The heading path: `(level, title)`, outermost first.
    stack: Vec<(u8, String)>,
}

impl SectionBuilder {
    fn path(&self) -> Option<String> {
        (!self.stack.is_empty()).then(|| {
            self.stack
                .iter()
                .map(|(_, t)| t.as_str())
                .collect::<Vec<_>>()
                .join(" › ")
        })
    }

    /// Add the blocks of spine document `spine`.
    pub fn add(&mut self, spine: u32, blocks: Vec<Block>) {
        let mut parts: Vec<Block> = Vec::new();
        let mut chars = 0usize;
        let mut body = false;
        let mut heading_at_start: Option<String> = self.path();
        for block in blocks.into_iter().flat_map(split_long) {
            let shown = block.shown();
            let n = shown.chars().count();
            let starts_chapter = matches!(block.heading, Some(1 | 2));
            if !parts.is_empty() && (chars + n > SECTION_CHARS || (starts_chapter && body)) {
                self.push(spine, std::mem::take(&mut parts), heading_at_start.take());
                chars = 0;
                body = false;
            }
            if let Some(level) = block.heading.filter(|l| *l <= 3) {
                let title = clean::normalize(&shown)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                if !title.is_empty() {
                    while self.stack.last().is_some_and(|(l, _)| *l >= level) {
                        self.stack.pop();
                    }
                    self.stack.push((level, title.chars().take(200).collect()));
                    let section = u32::try_from(self.out.sections.len()).ok();
                    self.out.outline.push((
                        u32::from(level) - 1,
                        self.stack.last().expect("pushed").1.clone(),
                        section,
                    ));
                }
            } else {
                body = true;
            }
            if parts.is_empty() {
                heading_at_start = self.path();
            }
            chars += n + 1;
            parts.push(block);
        }
        if !parts.is_empty() {
            self.push(spine, parts, heading_at_start);
        }
    }

    fn push(&mut self, spine: u32, parts: Vec<Block>, heading: Option<String>) {
        if self.out.sections.len() >= MAX_SECTIONS {
            return;
        }
        let from = parts.first().map_or(0, |b| b.from);
        let to = parts.last().map_or(0, Block::to);
        let joined = parts
            .iter()
            .map(Block::shown)
            .collect::<Vec<_>>()
            .join("\n");
        let (text, quality_ok) = clean::clean_section(&joined);
        if text.is_empty() {
            return;
        }
        self.out.sections.push(Section {
            spine,
            char_from: from,
            char_to: to,
            text,
            heading,
            quality_ok,
        });
    }

    pub fn finish(self) -> Sections {
        self.out
    }
}

/// Decode a text file: UTF-8 (BOM or not) or UTF-16 with a BOM.
pub fn decode_text(bytes: &[u8]) -> String {
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        [0xFF, 0xFE, rest @ ..] => String::from_utf16_lossy(
            &rest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect::<Vec<_>>(),
        ),
        [0xFE, 0xFF, rest @ ..] => String::from_utf16_lossy(
            &rest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes(*c))
                .collect::<Vec<_>>(),
        ),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Sections of a plain-text (`html`: false) or HTML file read from `file`.
pub(crate) fn text_sections(file: File, html: bool) -> Result<Sections, ReadError> {
    let mut bytes = Vec::new();
    file.take(MAX_DOC_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_DOC_BYTES {
        return Err(ReadError::Bad(format!(
            "the file is larger than {} MB",
            MAX_DOC_BYTES / (1024 * 1024)
        )));
    }
    let text = decode_text(&bytes);
    let blocks = if html {
        document_blocks(&text)
    } else {
        text_blocks(&text)
    };
    let mut builder = SectionBuilder::default();
    builder.add(0, blocks);
    Ok(builder.finish())
}

/// Resolve `href` (percent-encoded, relative to the folder `base`, which ends in `/`
/// or is empty) to an entry name of the archive.
fn resolve(base: &str, href: &str) -> String {
    let href = href.split('#').next().unwrap_or("");
    let decoded = percent_decode(href);
    let mut parts: Vec<&str> = if decoded.starts_with('/') {
        Vec::new()
    } else {
        base.split('/').filter(|p| !p.is_empty()).collect()
    };
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Some(Ok(v)) = s.get(i + 1..i + 3).map(|h| u8::from_str_radix(h, 16)) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Read one entry as text, within [`MAX_DOC_BYTES`].
fn entry_text(
    archive: &mut zip::ZipArchive<File>,
    name: &str,
) -> Result<Option<String>, ReadError> {
    let Some(index) = archive.index_for_name(name) else {
        return Ok(None);
    };
    let entry = archive.by_index(index)?;
    if entry.encrypted() {
        return Err(ReadError::Bad("the book is encrypted".into()));
    }
    if entry.size() > MAX_DOC_BYTES {
        return Err(ReadError::Bad(format!("{name} is too large")));
    }
    let _permit = crate::extract::BUDGET.acquire(entry.size());
    let mut bytes = Vec::new();
    entry.take(MAX_DOC_BYTES).read_to_end(&mut bytes)?;
    Ok(Some(decode_text(&bytes)))
}

/// Sections of the EPUB in `file`: its spine documents in spine order. `cancel` is
/// checked between spine documents (`Ok(None)`: cancelled).
pub(crate) fn epub_sections(
    file: File,
    cancel: &AtomicBool,
) -> Result<Option<Sections>, ReadError> {
    let size = file.metadata()?.len();
    if size > crate::reader::MAX_EPUB_BYTES {
        return Err(ReadError::Bad(format!(
            "the book is larger than {} MB",
            crate::reader::MAX_EPUB_BYTES / (1024 * 1024)
        )));
    }
    let mut archive = crate::extract::open_zip_file(file)?;
    let container = entry_text(&mut archive, "META-INF/container.xml")?
        .ok_or_else(|| ReadError::Bad("not an EPUB (no META-INF/container.xml)".into()))?;
    let opf_path = xml::elements(&container)
        .ok()
        .and_then(|els| {
            els.into_iter()
                .find(|e| e.name == "rootfile")
                .and_then(|e| e.attr("full-path").map(str::to_owned))
        })
        .ok_or_else(|| ReadError::Bad("the EPUB names no package file".into()))?;
    let opf_path = resolve("", &opf_path);
    let opf = entry_text(&mut archive, &opf_path)?
        .ok_or_else(|| ReadError::Bad(format!("the package file {opf_path} is missing")))?;
    let base = match opf_path.rfind('/') {
        Some(at) => opf_path[..=at].to_owned(),
        None => String::new(),
    };
    let elements = xml::elements(&opf).map_err(ReadError::Bad)?;
    let manifest: std::collections::HashMap<String, (String, String)> = elements
        .iter()
        .filter(|e| e.name == "item")
        .filter_map(|e| {
            Some((
                e.attr("id")?.to_owned(),
                (
                    resolve(&base, e.attr("href")?),
                    e.attr("media-type")
                        .unwrap_or_default()
                        .to_ascii_lowercase(),
                ),
            ))
        })
        .collect();
    let spine: Vec<&str> = elements
        .iter()
        .filter(|e| e.name == "itemref")
        .filter_map(|e| e.attr("idref"))
        .take(MAX_SPINE)
        .collect();
    let lang = elements
        .iter()
        .find(|e| e.name == "language")
        .map(|e| e.text.trim().to_owned())
        .filter(|l| !l.is_empty());
    // DRM: encrypted spine documents (font obfuscation lists only fonts).
    if let Some(enc) = entry_text(&mut archive, "META-INF/encryption.xml")? {
        let encrypted: Vec<String> = xml::elements(&enc)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.name == "cipherreference")
            .filter_map(|e| e.attr("uri").map(|u| resolve("", u)))
            .collect();
        let documents = spine
            .iter()
            .filter_map(|id| manifest.get(*id))
            .any(|(href, _)| encrypted.contains(href));
        if documents {
            return Err(ReadError::Bad("the book is protected (DRM)".into()));
        }
    }
    let mut builder = SectionBuilder::default();
    for (index, id) in spine.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let Some((href, media)) = manifest.get(*id) else {
            continue;
        };
        let markup = matches!(
            media.as_str(),
            "application/xhtml+xml" | "text/html" | "application/xml" | "text/xml" | ""
        );
        if !markup {
            continue;
        }
        let Some(text) = entry_text(&mut archive, href)? else {
            continue;
        };
        builder.add(
            u32::try_from(index).unwrap_or(u32::MAX),
            document_blocks(&text),
        );
    }
    let mut sections = builder.finish();
    sections.lang = lang;
    Ok(Some(sections))
}

/// Test fixtures: EPUBs built in memory.
#[cfg(test)]
pub(crate) mod fixtures {
    use std::io::Write;

    /// An EPUB with these spine documents `(file name, XHTML body)`, in spine order.
    pub fn epub(chapters: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("mimetype", stored).unwrap();
        zip.write_all(b"application/epub+zip").unwrap();
        zip.start_file("META-INF/container.xml", stored).unwrap();
        zip.write_all(
            br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        )
        .unwrap();
        let items: String = chapters
            .iter()
            .enumerate()
            .map(|(i, (name, _))| {
                format!(r#"<item id="c{i}" href="{name}" media-type="application/xhtml+xml"/>"#)
            })
            .collect();
        let refs: String = (0..chapters.len())
            .map(|i| format!(r#"<itemref idref="c{i}"/>"#))
            .collect();
        zip.start_file("OEBPS/content.opf", stored).unwrap();
        zip.write_all(
            format!(
                r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Test</dc:title><dc:language>en</dc:language></metadata><manifest>{items}</manifest><spine>{refs}</spine></package>"#
            )
            .as_bytes(),
        )
        .unwrap();
        for (name, body) in chapters {
            zip.start_file(format!("OEBPS/{}", super::percent_decode(name)), stored)
                .unwrap();
            zip.write_all(
                format!(
                    "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>T</title><style>p {{ color: red }}</style></head>\n<body>{body}</body></html>"
                )
                .as_bytes(),
            )
            .unwrap();
        }
        zip.finish().unwrap().into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The document's text content as the reader's `textNodes` gives it.
    fn text_content(blocks: &[Block]) -> String {
        blocks.iter().map(|b| b.raw.as_str()).collect()
    }

    #[test]
    fn blocks_record_their_offsets_in_the_text_content() {
        let doc = "<html><head><title>X</title></head><body>\n<h1>Chapter&#160;1</h1>\n<p>The <b>ice</b> dragon.</p><script>var x = 'no';</script>\n<p>It &amp; its lair.</p></body></html>";
        let blocks = document_blocks(doc);
        let shown: Vec<String> = blocks.iter().map(Block::shown).collect();
        assert_eq!(shown, ["Chapter 1", "The ice dragon.", "It & its lair."]);
        assert_eq!(blocks[0].heading, Some(1));
        // Offsets: "\n" (1) then "Chapter 1" (9) then "\n" … in the text content.
        let content = "\nChapter\u{a0}1\nThe ice dragon.\nIt & its lair.";
        let utf16: Vec<u16> = content.encode_utf16().collect();
        for b in &blocks {
            let slice = String::from_utf16(&utf16[b.from as usize..b.to() as usize]).unwrap();
            assert_eq!(slice, b.raw);
        }
        assert_eq!(blocks[1].from, 11);
        assert!(!text_content(&blocks).contains("var x"));
    }

    #[test]
    fn offsets_count_utf16_units() {
        let blocks = document_blocks("<body><p>😀 one</p><p>two</p></body>");
        assert_eq!(blocks[0].from, 0);
        assert_eq!(blocks[1].from, 6); // the emoji is two units
    }

    #[test]
    fn long_documents_split_into_sections_at_blocks_and_headings() {
        let para = "word ".repeat(300); // 1,500 characters
        let mut body = String::from("<h1>Combat</h1>");
        for _ in 0..12 {
            body += &format!("<p>{para}</p>");
        }
        body += "<h2>Grappling</h2><p>You can grapple a creature.</p>";
        let mut builder = SectionBuilder::default();
        builder.add(3, document_blocks(&format!("<body>{body}</body>")));
        let s = builder.finish();
        assert!(s.sections.len() >= 3, "{}", s.sections.len());
        for section in &s.sections {
            assert!(
                section.text.chars().count() <= SECTION_CHARS,
                "{}",
                section.text.len()
            );
            assert_eq!(section.spine, 3);
        }
        let last = s.sections.last().unwrap();
        assert!(
            last.text.starts_with("Grappling\nYou can grapple"),
            "{}",
            last.text
        );
        assert_eq!(last.heading.as_deref(), Some("Combat › Grappling"));
        assert_eq!(s.sections[0].heading.as_deref(), Some("Combat"));
        // Sections follow each other in the text content.
        for w in s.sections.windows(2) {
            assert!(w[0].char_to <= w[1].char_from);
        }
        assert_eq!(s.outline.len(), 2);
        assert_eq!(
            s.outline[1],
            (
                1,
                "Grappling".to_owned(),
                Some((s.sections.len() - 1) as u32)
            )
        );
    }

    #[test]
    fn a_huge_paragraph_is_cut_at_whitespace() {
        let para = "abc ".repeat(5_000); // 20,000 characters
        let blocks = document_blocks(&format!("<body><p>{para}</p></body>"));
        let mut builder = SectionBuilder::default();
        builder.add(0, blocks);
        let s = builder.finish();
        assert_eq!(s.sections.len(), 3);
        assert_eq!(s.sections[0].char_from, 0);
        assert_eq!(s.sections[1].char_from, s.sections[0].char_to);
        assert_eq!(s.sections[2].char_to, 20_000);
    }

    #[test]
    fn plain_text_paragraphs() {
        let blocks = text_blocks("First para\nline two.\n\n\nSecond.\n");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[1].from, 23);
        assert_eq!(decode_text(b"\xEF\xBB\xBFhi"), "hi");
        assert_eq!(decode_text(&[0xFF, 0xFE, b'h', 0, b'i', 0]), "hi");
    }

    #[test]
    fn epubs_read_in_spine_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.epub");
        std::fs::write(
            &path,
            fixtures::epub(&[
                ("one.xhtml", "<h1>One</h1><p>The ice dragon sleeps.</p>"),
                ("two%20b.xhtml", "<h1>Two</h1><p>A ﬁre giant wakes.</p>"),
            ]),
        )
        .unwrap();
        let s = epub_sections(File::open(&path).unwrap(), &AtomicBool::new(false))
            .unwrap()
            .unwrap();
        assert_eq!(s.sections.len(), 2);
        assert_eq!(s.sections[1].spine, 1);
        assert!(
            s.sections[1].text.contains("fire giant"),
            "{}",
            s.sections[1].text
        );
        assert_eq!(s.lang.as_deref(), Some("en"));
        // Not an EPUB.
        std::fs::write(&path, b"PK\x03\x04junk").unwrap();
        assert!(epub_sections(File::open(&path).unwrap(), &AtomicBool::new(false)).is_err());
    }

    #[test]
    fn hrefs_resolve_against_the_package() {
        assert_eq!(
            resolve("OEBPS/", "text/ch%201.xhtml#x"),
            "OEBPS/text/ch 1.xhtml"
        );
        assert_eq!(resolve("OEBPS/text/", "../img/a.png"), "OEBPS/img/a.png");
        assert_eq!(resolve("", "content.opf"), "content.opf");
    }
}
