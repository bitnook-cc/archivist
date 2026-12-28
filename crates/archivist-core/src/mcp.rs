//! The assistant's MCP server (design §7.5): the Model Context Protocol over stdio, one
//! JSON-RPC message per line. An MCP client (Claude Desktop, Claude Code, Codex, …)
//! starts it (`archivist mcp`, or the app's executable with the same arguments) and
//! works through the libraries' items with its tools.
//!
//! One server serves every library on this user's recent list ([`Libraries::Recent`]),
//! read again on every call, so a library opened later is there without setting the
//! client up again. Tools name the library they work on (`library`: its name or
//! folder); with only one library they may leave it out. `archivist mcp <folder>`
//! serves just that library ([`Libraries::One`]).
//!
//! It only reads catalogs ([`ReadOnlyLibrary`], so it runs while the app has a
//! library open); answers go to the library's inbox ([`crate::assistant::queue`]) for
//! its writer to apply.

use crate::{
    assistant::{self, Answer, ReadLimits},
    recent::same_root,
    thumbs::RenderConfig,
    Error, ItemFilter, ReadOnlyLibrary, RecentList, Result,
};
use serde_json::{json, Map, Value};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    io::{BufRead, Write},
    path::{Path, PathBuf},
    rc::Rc,
};

/// Protocol versions this server speaks, newest first.
const PROTOCOLS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
/// Pending items listed at most per call.
const MAX_PENDING: usize = 50;
/// Search results at most.
const MAX_RESULTS: usize = 50;
/// Tag values listed per group in `library_info`.
const VOCABULARY: usize = 40;

const INSTRUCTIONS: &str = "Archivist keeps catalogs of folders of documents (books, \
rulebooks, comics, maps): its libraries. You help describe their items. Start with \
list_libraries, then library_info for the library you work on: it lists the library's item \
types, its tag groups with the values already in use, and what to do. Pass that library's \
name as `library` to every other tool (it may be left out when there is only one). Then take \
pending_items a page at a time; for each item, look at its title and paths, read_item when \
that is not enough, and answer with tag_item (or skip_item when you can't tell). Reuse \
existing tag values where they fit. Answers are applied by the Archivist app.";

/// The libraries a server works on.
#[derive(Debug, Clone)]
pub enum Libraries {
    /// Just this library folder.
    One(PathBuf),
    /// Every library on a recent list (read again on each call).
    Recent(RecentList),
}

/// Serve MCP on `input` / `output` until the input ends. `renderer` lets the assistant
/// read PDFs.
pub fn serve(
    libraries: Libraries,
    renderer: Option<RenderConfig>,
    input: impl BufRead,
    mut output: impl Write,
) -> Result<()> {
    if let Libraries::One(root) = &libraries {
        // A wrong folder is the client's set-up: say so right away.
        ReadOnlyLibrary::open(root)?;
    }
    let server = Server {
        libraries,
        renderer,
        open: RefCell::new(Vec::new()),
    };
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => server.handle(&message),
            Err(e) => Some(error_reply(
                Value::Null,
                -32700,
                &format!("parse error: {e}"),
            )),
        };
        if let Some(reply) = reply {
            serde_json::to_writer(&mut output, &reply)
                .map_err(|e| Error::Conflict(e.to_string()))?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
    Ok(())
}

struct Server {
    libraries: Libraries,
    renderer: Option<RenderConfig>,
    /// Libraries opened so far, by root.
    open: RefCell<Vec<(PathBuf, Rc<ReadOnlyLibrary>)>>,
}

/// A library the server can work on.
struct Known {
    name: String,
    kind: String,
    root: PathBuf,
    available: bool,
}

fn error_reply(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn text(content: impl Into<String>) -> Value {
    json!({ "type": "text", "text": content.into() })
}

/// A tool's answer: its content blocks, or an error the model can read and act on.
type ToolResult = std::result::Result<Vec<Value>, String>;

impl Server {
    fn handle(&self, message: &Value) -> Option<Value> {
        let method = message.get("method")?.as_str()?;
        // Notifications (no id) get no answer.
        let id = message.get("id")?.clone();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => {
                let asked = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(PROTOCOLS[0]);
                let version = PROTOCOLS
                    .iter()
                    .find(|v| **v == asked)
                    .copied()
                    .unwrap_or(PROTOCOLS[0]);
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "archivist", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": INSTRUCTIONS,
                })
            }
            "ping" => json!({}),
            "tools/list" => json!({ "tools": tools() }),
            "tools/call" => {
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Map::new()));
                match self.call(name, &args) {
                    Ok(content) => json!({ "content": content, "isError": false }),
                    Err(message) => json!({ "content": [text(message)], "isError": true }),
                }
            }
            _ => return Some(error_reply(id, -32601, &format!("unknown method {method}"))),
        };
        Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    /// The libraries this server works on, newest first.
    fn known(&self) -> Vec<Known> {
        match &self.libraries {
            Libraries::One(root) => {
                let (name, kind) = match self.opened(root) {
                    Ok(lib) => (lib.config().name.clone(), lib.config().kind.clone()),
                    Err(_) => (folder_name(root), String::new()),
                };
                vec![Known {
                    name,
                    kind,
                    root: root.clone(),
                    available: true,
                }]
            }
            Libraries::Recent(list) => list
                .list()
                .into_iter()
                .map(|r| Known {
                    name: r.name,
                    kind: r.kind,
                    root: r.root,
                    available: r.available,
                })
                .collect(),
        }
    }

    fn opened(&self, root: &Path) -> Result<Rc<ReadOnlyLibrary>> {
        if let Some((_, lib)) = self.open.borrow().iter().find(|(r, _)| same_root(r, root)) {
            return Ok(Rc::clone(lib));
        }
        let lib = Rc::new(ReadOnlyLibrary::open(root)?);
        self.open
            .borrow_mut()
            .push((root.to_owned(), Rc::clone(&lib)));
        Ok(lib)
    }

    /// The library a call names in `library` (its name or folder), or the only one.
    fn library(&self, args: &Value) -> std::result::Result<Rc<ReadOnlyLibrary>, String> {
        let known = self.known();
        let asked = args
            .get("library")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let names = || {
            known
                .iter()
                .map(|k| format!("\"{}\"", k.name))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let found: Vec<&Known> = match asked {
            Some(asked) => {
                let by_name: Vec<&Known> = known
                    .iter()
                    .filter(|k| k.name.eq_ignore_ascii_case(asked))
                    .collect();
                if by_name.is_empty() {
                    known
                        .iter()
                        .filter(|k| same_root(&k.root, Path::new(asked)))
                        .collect()
                } else {
                    by_name
                }
            }
            None => known.iter().collect(),
        };
        let one = match (asked, found.as_slice()) {
            (_, [one]) => *one,
            (_, []) if known.is_empty() => {
                return Err("There are no libraries yet. Create or open one in the Archivist app first.".into())
            }
            (Some(asked), []) => return Err(format!("There is no library \"{asked}\". The libraries are {}.", names())),
            (Some(asked), _) => {
                return Err(format!("Several libraries are called \"{asked}\": name it by its folder instead (see list_libraries)."))
            }
            (None, _) => {
                return Err(format!("There are several libraries ({}): say which one with `library`.", names()))
            }
        };
        if !one.available {
            return Err(format!(
                "\"{}\" can't be reached right now ({}). If it's on an external drive or a share, connect it.",
                one.name,
                one.root.display()
            ));
        }
        self.opened(&one.root).map_err(|e| e.to_string())
    }

    fn list_libraries(&self) -> Vec<Value> {
        let libraries: Vec<Value> = self
            .known()
            .iter()
            .map(|k| {
                let mut entry = json!({
                    "name": k.name,
                    "kind": k.kind,
                    "folder": k.root.display().to_string(),
                    "available": k.available,
                });
                if let Some(lib) = k.available.then(|| self.opened(&k.root).ok()).flatten() {
                    if let Ok(p) = lib.assistant_progress() {
                        entry["items"] = json!(p.items);
                        entry["left_to_describe"] =
                            json!(p.items.saturating_sub(p.done + p.queued));
                    }
                    entry["can_read_files"] = json!(assistant::allowed(lib.id()));
                }
                entry
            })
            .collect();
        let note = if libraries.is_empty() {
            "There are no libraries yet. Create or open one in the Archivist app first."
        } else {
            "Pass a library's name as `library` to the other tools."
        };
        vec![text(pretty(
            &json!({ "libraries": libraries, "note": note }),
        ))]
    }

    fn call(&self, name: &str, args: &Value) -> ToolResult {
        let fail = |e: Error| e.to_string();
        if name == "list_libraries" {
            return Ok(self.list_libraries());
        }
        if !TOOLS.contains(&name) {
            return Err(format!("unknown tool {name}"));
        }
        let library = self.library(args)?;
        match name {
            "library_info" => library_info(&library).map_err(fail),
            "pending_items" => {
                let limit = arg_usize(args, "limit").unwrap_or(10).clamp(1, MAX_PENDING);
                let items = library.assistant_pending(limit).map_err(fail)?;
                let progress = library.assistant_progress().map_err(fail)?;
                let left = progress
                    .items
                    .saturating_sub(progress.done + progress.queued);
                Ok(vec![text(pretty(&json!({
                    "items": items,
                    "left": left,
                    "note": if items.is_empty() { "Nothing left to do." } else {
                        "Answer each with tag_item or skip_item; they leave this list once answered."
                    },
                })))])
            }
            "get_item" => {
                let uid = arg_str(args, "uid")?;
                let detail = library
                    .item_get(uid)
                    .map_err(fail)?
                    .ok_or_else(|| format!("there is no item {uid}"))?;
                let paths: Vec<&str> = detail
                    .blobs
                    .iter()
                    .flat_map(|b| b.locations.iter().map(|l| l.path.as_str()))
                    .collect();
                let mut tags: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
                for t in &detail.tags {
                    tags.entry(t.facet.as_str())
                        .or_default()
                        .push(t.name.as_str());
                }
                Ok(vec![text(pretty(&json!({
                    "uid": detail.item.uid,
                    "title": detail.item.title,
                    "fields": place_fields(&detail.item),
                    "tags": tags,
                    "paths": paths,
                    "part_of": detail.part_of,
                    "parts": detail.parts,
                })))])
            }
            "read_item" => {
                let uid = arg_str(args, "uid")?;
                let defaults = ReadLimits::default();
                let limits = ReadLimits {
                    max_chars: arg_usize(args, "max_chars").unwrap_or(defaults.max_chars),
                    pages: arg_usize(args, "pages").unwrap_or(defaults.pages),
                    max_images: arg_usize(args, "max_images").unwrap_or(defaults.max_images),
                    image_px: defaults.image_px,
                };
                let content = library
                    .assistant_read(uid, self.renderer.as_ref(), limits)
                    .map_err(fail)?;
                let mut blocks = Vec::new();
                let mut head = String::new();
                if !content.notes.is_empty() {
                    head = format!("Notes: {}\n\n", content.notes.join("; "));
                }
                if content.text.is_empty() {
                    head.push_str("(no text)");
                } else {
                    head.push_str(&content.text);
                    if content.truncated {
                        head.push_str(
                            "\n\n[… more follows; ask for more pages or characters if needed]",
                        );
                    }
                }
                blocks.push(text(head));
                for jpeg in &content.images {
                    blocks.push(json!({
                        "type": "image",
                        "data": base64(jpeg),
                        "mimeType": "image/jpeg",
                    }));
                }
                Ok(blocks)
            }
            "tag_item" | "skip_item" => {
                let uid = arg_str(args, "uid")?.to_owned();
                let mut answer = Answer {
                    uid,
                    note: args.get("note").and_then(Value::as_str).map(str::to_owned),
                    ..Answer::default()
                };
                if name == "tag_item" {
                    answer.item_type = args
                        .get("type")
                        .and_then(Value::as_str)
                        .filter(|t| !t.trim().is_empty())
                        .map(str::to_owned);
                    if let Some(tags) = args.get("tags").and_then(Value::as_object) {
                        for (group, values) in tags {
                            let values: Vec<String> = match values {
                                Value::Array(list) => list
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect(),
                                Value::String(one) => vec![one.clone()],
                                _ => {
                                    return Err(format!(
                                        "the tags of '{group}' must be a list of names"
                                    ))
                                }
                            };
                            answer.tags.insert(group.clone(), values);
                        }
                    }
                    if let Some(fields) = args.get("fields").and_then(Value::as_object) {
                        for (field, value) in fields {
                            let value = match value {
                                Value::String(s) => s.clone(),
                                Value::Number(n) => n.to_string(),
                                _ => {
                                    return Err(format!(
                                        "the field '{field}' must be text or a number"
                                    ))
                                }
                            };
                            answer.fields.insert(field.clone(), value);
                        }
                    }
                }
                library.assistant_check(&answer).map_err(fail)?;
                assistant::queue(&library.meta_dir(), &answer).map_err(fail)?;
                Ok(vec![text(
                    "Saved. Archivist applies it within seconds while it has the library open \
                     (else the next time it opens it).",
                )])
            }
            "search" => {
                let query = arg_str(args, "query")?;
                let limit = arg_usize(args, "limit").unwrap_or(20).clamp(1, MAX_RESULTS);
                let page = library
                    .items_query(
                        &ItemFilter {
                            text: Some(query.to_owned()),
                            ..ItemFilter::default()
                        },
                        None,
                        limit,
                    )
                    .map_err(fail)?;
                let items: Vec<Value> = page
                    .items
                    .iter()
                    .map(|i| json!({ "uid": i.uid, "title": i.title, "fields": place_fields(i) }))
                    .collect();
                Ok(vec![text(pretty(&json!({ "items": items })))])
            }
            other => Err(format!("unknown tool {other}")),
        }
    }
}

fn library_info(library: &ReadOnlyLibrary) -> Result<Vec<Value>> {
    let config = library.config();
    let vocabulary: Vec<Value> = library
        .assistant_vocabulary(VOCABULARY)?
        .into_iter()
        .filter(|(id, ..)| id != crate::tags::TYPE)
        .map(|(id, label, values)| json!({ "id": id, "label": label, "values_in_use": values }))
        .collect();
    let progress = library.assistant_progress()?;
    let reading = assistant::allowed(library.id());
    let kept: Vec<&str> = config
        .organize
        .folders
        .iter()
        .filter(|f| f.scheme == crate::FolderSchemeKind::Keep)
        .map(|f| f.path.as_str())
        .collect();
    Ok(vec![text(pretty(&json!({
        "name": config.name,
        "kind": config.kind,
        "types": config.types.list,
        "tag_groups": vocabulary,
        "fields": ["title", "series", "volume", "issue", "year", "author", "publisher", "isbn"],
        "levels": config.schema.levels,
        "file_names": config.schema.template,
        "folders_left_as_they_are": kept,
        "progress": progress,
        "can_read_files": reading,
        "how_to": [
            "Take pending_items (10 at a time), and answer every item with tag_item or skip_item.",
            "type: exactly one of `types` (e.g. a battle map is \"Map\", a single monster's stat block \"Monster\", a subclass or class option \"Character option\").",
            "tags: per tag group id, a few short values. Reuse values_in_use where they fit; add new ones when needed. For maps, describe what is shown (\"Ship\", \"Harbor\", \"Dungeon\", \"Forest\", \"Naval combat\").",
            "fields: only what you are sure of (title, series, volume, year, publisher…). They go on the item right away. The folder `levels` (e.g. publisher and series) are where the item belongs: naming all of them places it, and the user's Organize makes its folders from them and its file name with `file_names` (e.g. {title}, {volume}, {year}). Reuse the spellings of values_in_use and of other items' fields. Give a clean, properly capitalized title (\"Curse of Strahd\", not \"cos_final_v2\"), without the volume, edition or file type in it.",
            "Items in folders_left_as_they_are stay where they are: give them a type, tags and fields, but no folder levels (they are ignored there).",
            "read_item shows the first pages' text, or pictures for maps and comics. Titles and paths often say enough; read only when they don't.",
            if reading { "Reading files is allowed." } else { assistant::NOT_ALLOWED },
        ],
    })))])
}

/// An item's fields with its place (unless only suggested) as fields.
fn place_fields(item: &crate::catalog::ItemSummary) -> Value {
    if item.path_suggested {
        item.fields.clone()
    } else {
        crate::ontology::fields_with_place(&item.fields, &item.path)
    }
}

/// A folder's last name, for a library whose catalog can't be read.
fn folder_name(root: &Path) -> String {
    root.file_name().map_or_else(
        || root.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

fn arg_str<'a>(args: &'a Value, key: &str) -> std::result::Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("'{key}' is missing"))
}

fn arg_usize(args: &Value, key: &str) -> Option<usize> {
    args.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
}

/// The tools and their input schemas.
/// Tools that work on one library (all but `list_libraries`).
const TOOLS: &[&str] = &[
    "library_info",
    "pending_items",
    "get_item",
    "read_item",
    "tag_item",
    "skip_item",
    "search",
];

fn tools() -> Value {
    let library = json!({
        "type": "string",
        "description": "The library's name (or folder), from list_libraries. May be left out when there is only one.",
    });
    json!([
        {
            "name": "list_libraries",
            "description": "The user's Archivist libraries: name, kind, folder, how many items are left to describe, and whether you may read their files. Call this first.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        },
        {
            "name": "library_info",
            "description": "A library: its item types, tag groups with the values already in use, fields, progress, and how to answer. Call this before working on a library.",
            "inputSchema": { "type": "object", "properties": { "library": library }, "additionalProperties": false },
        },
        {
            "name": "pending_items",
            "description": "Items not described yet, oldest first: uid, title, current type, file paths, the product it is part of. Answer each with tag_item or skip_item.",
            "inputSchema": {
                "type": "object",
                "properties": { "library": library, "limit": { "type": "integer", "minimum": 1, "maximum": MAX_PENDING, "description": "How many (default 10)." } },
                "additionalProperties": false,
            },
        },
        {
            "name": "get_item",
            "description": "An item's details: title, fields, tags, file paths, the product it is a part of and its parts.",
            "inputSchema": {
                "type": "object",
                "properties": { "library": library, "uid": { "type": "string" } },
                "required": ["uid"],
                "additionalProperties": false,
            },
        },
        {
            "name": "read_item",
            "description": "Read an item: the text of a PDF's or EPUB's first pages, the pages of a comic, the pictures of a map folder, or a PDF's first page as a picture when it has little text. Needs the user's permission on this computer.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "library": library,
                    "uid": { "type": "string" },
                    "pages": { "type": "integer", "minimum": 1, "description": "Pages read for text (default 4)." },
                    "max_chars": { "type": "integer", "minimum": 200, "maximum": assistant::MAX_CHARS, "description": "Characters of text (default 6000)." },
                    "max_images": { "type": "integer", "minimum": 0, "maximum": assistant::MAX_IMAGES, "description": "Pictures (default 2)." },
                },
                "required": ["uid"],
                "additionalProperties": false,
            },
        },
        {
            "name": "tag_item",
            "description": "Describe an item: its type (one of the library's types), tags per tag group, and fields you are sure of. Replaces your earlier answer for it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "library": library,
                    "uid": { "type": "string" },
                    "type": { "type": "string", "description": "One of library_info's types." },
                    "tags": {
                        "type": "object",
                        "description": "Tag group id → list of values, e.g. {\"topics\": [\"Ship\", \"Naval combat\"]}.",
                        "additionalProperties": { "type": "array", "items": { "type": "string" } },
                    },
                    "fields": {
                        "type": "object",
                        "description": "Field → value, e.g. {\"title\": \"Saga\", \"volume\": \"3\", \"publisher\": \"Image\", \"series\": \"Saga\"}. The item changes right away; the folder levels (library_info's levels) place it, and folders and file names are made from them when the user organizes (see library_info's file_names).",
                        "additionalProperties": { "type": "string" },
                    },
                    "note": { "type": "string", "description": "A short reason, kept with the answer." },
                },
                "required": ["uid"],
                "additionalProperties": false,
            },
        },
        {
            "name": "skip_item",
            "description": "Mark an item as looked at without describing it (when you can't tell what it is).",
            "inputSchema": {
                "type": "object",
                "properties": { "library": library, "uid": { "type": "string" }, "note": { "type": "string" } },
                "required": ["uid"],
                "additionalProperties": false,
            },
        },
        {
            "name": "search",
            "description": "Search the library by title, path, tags and type (every word must match), e.g. to see how similar items were described.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "library": library,
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_RESULTS },
                },
                "required": ["query"],
                "additionalProperties": false,
            },
        },
    ])
}

/// Standard base64 (RFC 4648, padded).
pub(crate) fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
