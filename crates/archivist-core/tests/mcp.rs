//! The assistant's MCP server over its line protocol (design §7.5).

use archivist_core::{assistant, mcp, Library, NoProgress};
use serde_json::{json, Value};
use std::{fs, path::Path, sync::atomic::AtomicBool};

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// Send `messages` (one per line) and return the replies.
fn session(root: &Path, messages: &[Value]) -> Vec<Value> {
    let input: String = messages.iter().map(|m| format!("{m}\n")).collect();
    let mut output = Vec::new();
    mcp::serve(root, None, input.as_bytes(), &mut output).unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn call(id: u64, name: &str, arguments: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": name, "arguments": arguments } })
}

fn text_of(reply: &Value) -> String {
    reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn a_client_works_through_the_queue() {
    archivist_core::home::isolate_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "Adventures/Sea Raid/Sea Raid.pdf",
        b"%PDF-1.4 sea raid",
    );
    write(root, "Adventures/Sea Raid/Maps/deck.jpg", b"deck");
    write(root, "Adventures/Sea Raid/Maps/harbor.jpg", b"harbor");
    let mut library = Library::create(root, "RPGs", "ttrpg").unwrap();
    let cancel = AtomicBool::new(false);
    library.scan(&NoProgress, &cancel).unwrap();
    library.analyze(&NoProgress, &cancel).unwrap();

    let replies = session(
        root,
        &[
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                    "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                                "clientInfo": { "name": "test", "version": "1" } } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            call(3, "library_info", json!({})),
            call(4, "pending_items", json!({ "limit": 5 })),
        ],
    );
    // No answer to the notification.
    assert_eq!(replies.len(), 4);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "archivist");
    let tools: Vec<&str> = replies[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        tools,
        [
            "library_info",
            "pending_items",
            "get_item",
            "read_item",
            "tag_item",
            "skip_item",
            "search"
        ]
    );
    let info: Value = serde_json::from_str(&text_of(&replies[2])).unwrap();
    assert!(info["types"].as_array().unwrap().contains(&json!("Map")));
    assert_eq!(info["can_read_files"], false);
    let pending: Value = serde_json::from_str(&text_of(&replies[3])).unwrap();
    let items = pending["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let maps = items
        .iter()
        .find(|i| i["title"] == "Sea Raid Maps")
        .unwrap();
    let uid = maps["uid"].as_str().unwrap();

    let replies = session(
        root,
        &[
            call(1, "tag_item", json!({ "uid": uid, "type": "Spaceship" })),
            call(2, "read_item", json!({ "uid": uid })),
            call(
                3,
                "tag_item",
                json!({ "uid": uid, "type": "Map",
                        "tags": { "topics": ["Naval combat", "Harbor"] }, "note": "deck plans" }),
            ),
            call(4, "pending_items", json!({})),
            json!({ "jsonrpc": "2.0", "id": 5, "method": "no/such" }),
        ],
    );
    assert_eq!(replies[0]["result"]["isError"], true);
    assert!(text_of(&replies[0]).contains("Map"), "lists the types");
    assert_eq!(
        replies[1]["result"]["isError"], true,
        "reading is not allowed yet"
    );
    assert_eq!(replies[2]["result"]["isError"], false);
    let pending: Value = serde_json::from_str(&text_of(&replies[3])).unwrap();
    assert_eq!(pending["items"].as_array().unwrap().len(), 1);
    assert_eq!(replies[4]["error"]["code"], -32601);

    // The writer applies it.
    assert_eq!(library.assistant_import().unwrap().applied, 1);
    let detail = library.catalog().item_get(uid).unwrap().unwrap();
    assert!(detail
        .tags
        .iter()
        .any(|t| t.name == "Naval combat" && t.source == assistant::SOURCE));
}
