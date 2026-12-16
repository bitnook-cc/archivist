//! Settings › Assistant: setting MCP clients up to start Archivist's MCP server
//! (design §7.5), so nobody has to copy commands or edit configuration files.
//!
//! - Claude Desktop, Cursor and VS Code keep their MCP servers in a JSON file: Archivist
//!   adds (or updates) its own entry, keeps everything else, and leaves a copy of the
//!   file as it was next to it. A file that isn't valid JSON (VS Code allows comments)
//!   is left alone. Claude Desktop on Windows has kept its file in three places over
//!   its versions: the one it reads gets the entry, and older copies that start
//!   Archivist some other way are updated too.
//! - Codex keeps them in `~/.codex/config.toml`: edited the same way, formatting kept.
//! - Claude Code keeps them in `~/.claude.json`, which it rewrites while it runs, so
//!   Archivist asks its command line (`claude mcp add --scope user`) instead.
//!
//! The entry is always called `archivist` and starts this executable with `mcp`: one
//! server for every library (see `archivist_core::mcp`).

use serde::Serialize;
use serde_json::{json, Map, Value};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// The name of Archivist's entry in a client's configuration.
pub const NAME: &str = "archivist";

/// How a client starts the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub command: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientId {
    ClaudeDesktop,
    ClaudeCode,
    Codex,
    Cursor,
    VsCode,
}

const ALL: [ClientId; 5] = [
    ClientId::ClaudeDesktop,
    ClientId::ClaudeCode,
    ClientId::Codex,
    ClientId::Cursor,
    ClientId::VsCode,
];

/// Whether a client starts Archivist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Connection {
    /// No entry.
    No,
    /// The entry starts this executable as it should.
    Yes,
    /// An entry that starts something else (an older set-up, or the app moved).
    Outdated,
}

/// One MCP client, as Settings › Assistant shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpClient {
    pub id: ClientId,
    pub name: &'static str,
    /// It looks installed on this computer.
    pub found: bool,
    pub connection: Connection,
    /// What to do after adding it ("Restart Claude Desktop").
    pub then: &'static str,
}

/// The user's folders the clients keep their settings in.
#[derive(Debug, Clone)]
pub struct Places {
    pub home: PathBuf,
    /// `%APPDATA%` on Windows, `~/Library/Application Support` on macOS, `~/.config`.
    pub config: PathBuf,
    /// `%LOCALAPPDATA%` on Windows (Microsoft Store apps keep their files under it).
    pub local: Option<PathBuf>,
    /// `$CODEX_HOME`, when set.
    pub codex_home: Option<PathBuf>,
}

impl Places {
    pub fn user() -> Option<Places> {
        Some(Places {
            home: dirs::home_dir()?,
            config: dirs::config_dir()?,
            local: dirs::data_local_dir(),
            codex_home: std::env::var_os("CODEX_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
        })
    }

    /// Claude Desktop's configuration files whose folders exist, the one it reads first.
    /// Newer versions on Windows keep their data in `%LOCALAPPDATA%\Claude-Data\claude_…`
    /// (the newest such file first); older Microsoft Store versions in their package
    /// folder; the rest in `Claude` in the config folder, which is where a first set-up
    /// goes when none is there.
    fn claude_desktop(&self) -> Vec<PathBuf> {
        const FILE: &str = "claude_desktop_config.json";
        let subfolders = |dir: PathBuf, prefix: &str| -> Vec<PathBuf> {
            fs::read_dir(dir)
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| {
                            p.is_dir()
                                && p.file_name().is_some_and(|n| {
                                    n.to_string_lossy().to_lowercase().starts_with(prefix)
                                })
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut data: Vec<PathBuf> = self
            .local
            .as_ref()
            .map(|local| subfolders(local.join("Claude-Data"), "claude"))
            .unwrap_or_default()
            .into_iter()
            .map(|d| d.join(FILE))
            .collect();
        let modified = |f: &PathBuf| fs::metadata(f).and_then(|m| m.modified()).ok();
        data.sort_by_key(|f| std::cmp::Reverse(modified(f)));
        let store = self
            .local
            .as_ref()
            .map(|local| subfolders(local.join("Packages"), "claude_"))
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.join("LocalCache/Roaming/Claude"))
            .filter(|p| p.is_dir())
            .map(|p| p.join(FILE));
        let plain = Some(self.config.join("Claude").join(FILE))
            .filter(|f| f.parent().is_some_and(Path::is_dir));
        let mut files: Vec<PathBuf> = data.into_iter().chain(store).chain(plain).collect();
        if files.is_empty() {
            files.push(self.config.join("Claude").join(FILE));
        }
        files
    }

    fn cursor(&self) -> PathBuf {
        self.home.join(".cursor/mcp.json")
    }

    fn vs_code(&self) -> PathBuf {
        self.config.join("Code/User/mcp.json")
    }

    fn codex(&self) -> PathBuf {
        self.codex_home
            .clone()
            .unwrap_or_else(|| self.home.join(".codex"))
            .join("config.toml")
    }

    fn claude_code(&self) -> PathBuf {
        self.home.join(".claude.json")
    }
}

/// Every client this computer seems to have first, then the others.
pub fn clients(places: &Places, server: &Server) -> Vec<McpClient> {
    let mut list: Vec<McpClient> = ALL.iter().map(|&id| client(places, server, id)).collect();
    list.sort_by_key(|c| !c.found);
    list
}

fn client(places: &Places, server: &Server, id: ClientId) -> McpClient {
    let (name, then) = match id {
        ClientId::ClaudeDesktop => (
            "Claude Desktop",
            "Quit and reopen Claude Desktop to use it.",
        ),
        ClientId::ClaudeCode => ("Claude Code", "Start a new Claude Code session to use it."),
        ClientId::Codex => ("Codex", "Start a new Codex session to use it."),
        ClientId::Cursor => ("Cursor", "Cursor picks it up in Settings › MCP."),
        ClientId::VsCode => ("VS Code", "Start it from the MCP servers list in VS Code."),
    };
    let (found, connection) = match id {
        ClientId::ClaudeDesktop => json_state(&places.claude_desktop()[0], "mcpServers", server),
        ClientId::Cursor => json_state(&places.cursor(), "mcpServers", server),
        ClientId::VsCode => json_state(&places.vs_code(), "servers", server),
        ClientId::ClaudeCode => {
            let (file, connection) = json_state(&places.claude_code(), "mcpServers", server);
            (file || claude_command(places).is_some(), connection)
        }
        ClientId::Codex => toml_state(&places.codex(), server),
    };
    McpClient {
        id,
        name,
        found,
        connection,
        then,
    }
}

/// Set a client up to start the server. Returns what was done, in a sentence.
pub fn connect(places: &Places, server: &Server, id: ClientId) -> Result<String, String> {
    match id {
        ClientId::ClaudeDesktop => claude_desktop_add(places, server),
        ClientId::Cursor => json_add(&places.cursor(), "mcpServers", server, false),
        ClientId::VsCode => json_add(&places.vs_code(), "servers", server, true),
        ClientId::Codex => toml_add(&places.codex(), server),
        ClientId::ClaudeCode => claude_code_add(places, server),
    }
}

/// Claude Desktop: the file it reads, and every older copy of its settings that already
/// starts Archivist, so none is left starting it the old way.
fn claude_desktop_add(places: &Places, server: &Server) -> Result<String, String> {
    let files = places.claude_desktop();
    let mut said = vec![json_add(&files[0], "mcpServers", server, false)?];
    for file in &files[1..] {
        if json_state(file, "mcpServers", server).1 == Connection::Outdated {
            said.push(json_add(file, "mcpServers", server, false)?);
        }
    }
    Ok(said.join(" "))
}

/// Whether the client's folder is there, and what its entry says.
fn json_state(file: &Path, key: &str, server: &Server) -> (bool, Connection) {
    let found = file.parent().is_some_and(Path::is_dir);
    let entry = fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|config| config.get(key)?.get(NAME).cloned());
    (found, connection_of(entry.as_ref(), server))
}

fn connection_of(entry: Option<&Value>, server: &Server) -> Connection {
    let Some(entry) = entry else {
        return Connection::No;
    };
    let args: Vec<&str> = entry
        .get("args")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if entry.get("command").and_then(Value::as_str) == Some(server.command.as_str())
        && args == server.args
    {
        Connection::Yes
    } else {
        Connection::Outdated
    }
}

/// Add (or replace) Archivist's entry under `key` in a JSON configuration file.
fn json_add(file: &Path, key: &str, server: &Server, typed: bool) -> Result<String, String> {
    let shown = file.display();
    let mut config = match fs::read(file) {
        Ok(bytes) if bytes.iter().all(u8::is_ascii_whitespace) => Value::Object(Map::new()),
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).map_err(|_| {
            format!("{shown} isn't plain JSON (it may have comments), so Archivist left it alone. Copy the configuration under “Another app that speaks MCP” into it by hand.")
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Object(Map::new()),
        Err(e) => return Err(format!("Couldn't read {shown}: {e}")),
    };
    let Some(root) = config.as_object_mut() else {
        return Err(format!(
            "{shown} doesn't hold settings Archivist understands, so it left it alone."
        ));
    };
    let servers = root.entry(key).or_insert_with(|| Value::Object(Map::new()));
    let Some(servers) = servers.as_object_mut() else {
        return Err(format!(
            "\"{key}\" in {shown} isn't a list of servers, so Archivist left the file alone."
        ));
    };
    let mut entry = json!({ "command": server.command, "args": server.args });
    if typed {
        entry["type"] = json!("stdio");
    }
    servers.insert(NAME.to_owned(), entry);
    let text = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())? + "\n";
    let backup = write_keeping_copy(file, text.as_bytes())?;
    Ok(match backup {
        Some(copy) => format!(
            "Added Archivist to {shown}. The file as it was is in {}.",
            copy.display()
        ),
        None => format!("Added Archivist to {shown}."),
    })
}

fn toml_state(file: &Path, server: &Server) -> (bool, Connection) {
    let found = file.parent().is_some_and(Path::is_dir);
    let entry = fs::read_to_string(file)
        .ok()
        .and_then(|text| text.parse::<toml_edit::DocumentMut>().ok())
        .and_then(|doc| {
            let table = doc.get("mcp_servers")?.get(NAME)?;
            let command = table.get("command")?.as_str()?.to_owned();
            let args: Vec<Value> = table
                .get("args")
                .and_then(|a| a.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str())
                        .map(|s| json!(s))
                        .collect()
                })
                .unwrap_or_default();
            Some(json!({ "command": command, "args": args }))
        });
    (found, connection_of(entry.as_ref(), server))
}

/// Add (or replace) `[mcp_servers.archivist]` in Codex's `config.toml`.
fn toml_add(file: &Path, server: &Server) -> Result<String, String> {
    let shown = file.display();
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("Couldn't read {shown}: {e}")),
    };
    let mut doc = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| format!("{shown} isn't valid TOML, so Archivist left it alone."))?;
    let servers = doc
        .entry("mcp_servers")
        .or_insert_with(|| {
            let mut t = toml_edit::Table::new();
            t.set_implicit(true);
            toml_edit::Item::Table(t)
        })
        .as_table_mut()
        .ok_or_else(|| {
            format!("mcp_servers in {shown} isn't a table, so Archivist left the file alone.")
        })?;
    let mut entry = toml_edit::Table::new();
    entry["command"] = toml_edit::value(server.command.as_str());
    let mut args = toml_edit::Array::new();
    for a in &server.args {
        args.push(a.as_str());
    }
    entry["args"] = toml_edit::value(args);
    servers.insert(NAME, toml_edit::Item::Table(entry));
    let backup = write_keeping_copy(file, doc.to_string().as_bytes())?;
    Ok(match backup {
        Some(copy) => format!(
            "Added Archivist to {shown}. The file as it was is in {}.",
            copy.display()
        ),
        None => format!("Added Archivist to {shown}."),
    })
}

/// Write `file`, first copying what was there to `<name>.before-archivist.<ext>`.
fn write_keeping_copy(file: &Path, bytes: &[u8]) -> Result<Option<PathBuf>, String> {
    let shown = file.display();
    let dir = file
        .parent()
        .ok_or_else(|| format!("{shown} has no folder"))?;
    fs::create_dir_all(dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
    let copy = if file.exists() {
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        let ext = file
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let copy = dir.join(format!("{stem}.before-archivist{ext}"));
        fs::copy(file, &copy).map_err(|e| format!("Couldn't keep a copy of {shown}: {e}"))?;
        Some(copy)
    } else {
        None
    };
    let temp = dir.join(format!(
        ".{}.archivist-tmp",
        file.file_name().unwrap_or_default().to_string_lossy()
    ));
    fs::write(&temp, bytes).map_err(|e| format!("Couldn't write {shown}: {e}"))?;
    fs::rename(&temp, file).map_err(|e| {
        let _ = fs::remove_file(&temp);
        format!("Couldn't write {shown}: {e}")
    })?;
    Ok(copy)
}

/// The `claude` command: on the PATH, or where its installers put it (an app started
/// from the Dock or Start menu doesn't get a terminal's PATH).
fn claude_command(places: &Places) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["claude.exe", "claude.cmd"]
    } else {
        &["claude"]
    };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    dirs.extend([
        places.home.join(".local/bin"),
        places.home.join(".claude/local"),
        places.home.join(".npm-global/bin"),
        places.config.join("npm"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    dirs.iter()
        .flat_map(|d| names.iter().map(move |n| d.join(n)))
        .find(|p| p.is_file())
}

fn claude_code_add(places: &Places, server: &Server) -> Result<String, String> {
    let manual = format!(
        "Run this in a terminal instead: claude mcp add --scope user {NAME} -- {}",
        std::iter::once(&server.command)
            .chain(&server.args)
            .map(|a| quote(a))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let claude = claude_command(places)
        .ok_or_else(|| format!("Couldn't find Claude Code's `claude` command. {manual}"))?;
    // An older entry first goes (no entry is fine too).
    let _ = run(
        &claude,
        ["mcp", "remove", "--scope", "user", NAME].map(OsString::from),
    );
    let mut args: Vec<OsString> = ["mcp", "add", "--scope", "user", NAME, "--"]
        .map(OsString::from)
        .into();
    args.push(OsString::from(&server.command));
    args.extend(server.args.iter().map(OsString::from));
    match run(&claude, args) {
        Ok(()) => Ok("Added Archivist to Claude Code, for every project.".into()),
        Err(e) => Err(format!("Claude Code said: {e} {manual}")),
    }
}

fn run(program: &Path, args: impl IntoIterator<Item = OsString>) -> Result<(), String> {
    let is_script = program
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd"));
    let mut command = if is_script {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(program);
        c
    } else {
        Command::new(program)
    };
    command.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let out = command.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let said = String::from_utf8_lossy(if out.stderr.is_empty() {
            &out.stdout
        } else {
            &out.stderr
        })
        .trim()
        .to_owned();
        Err(if said.is_empty() {
            format!("it stopped ({})", out.status)
        } else {
            said
        })
    }
}

/// Quote an argument for a shell when it needs it.
fn quote(arg: &str) -> String {
    if arg
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_./:\\".contains(c))
    {
        arg.to_owned()
    } else {
        format!("\"{}\"", arg.replace('"', "\\\""))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(dir: &Path) -> Places {
        Places {
            home: dir.join("home"),
            config: dir.join("config"),
            local: Some(dir.join("local")),
            codex_home: None,
        }
    }

    fn server() -> Server {
        Server {
            command: "C:/Apps/Archivist/archivist-app.exe".into(),
            args: vec!["mcp".into()],
        }
    }

    fn state(p: &Places, id: ClientId) -> McpClient {
        clients(p, &server())
            .into_iter()
            .find(|c| c.id == id)
            .unwrap()
    }

    #[test]
    fn claude_desktop_keeps_its_other_servers_and_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let p = places(dir.path());
        let file = p.config.join("Claude/claude_desktop_config.json");
        assert!(!state(&p, ClientId::ClaudeDesktop).found);

        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let before = r#"{ "mcpServers": { "files": { "command": "npx", "args": ["fs"] }, "archivist": { "command": "old.exe", "args": ["mcp", "D:/Comics"] } }, "theme": "dark" }"#;
        fs::write(&file, before).unwrap();
        let c = state(&p, ClientId::ClaudeDesktop);
        assert!(c.found);
        assert_eq!(
            c.connection,
            Connection::Outdated,
            "a set-up for one library"
        );

        let said = connect(&p, &server(), ClientId::ClaudeDesktop).unwrap();
        assert!(said.contains("before-archivist"), "{said}");
        let after: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(after["mcpServers"]["files"]["command"], "npx");
        assert_eq!(after["theme"], "dark");
        assert_eq!(
            after["mcpServers"]["archivist"],
            json!({ "command": server().command, "args": ["mcp"] })
        );
        assert_eq!(
            fs::read_to_string(file.with_file_name("claude_desktop_config.before-archivist.json"))
                .unwrap(),
            before
        );
        assert_eq!(
            state(&p, ClientId::ClaudeDesktop).connection,
            Connection::Yes
        );
    }

    #[test]
    fn claude_desktop_on_windows_uses_its_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let p = places(dir.path());
        let local = p.local.clone().unwrap();
        let data = local.join("Claude-Data/claude_abc123/claude_desktop_config.json");
        let store = local
            .join("Packages/Claude_abc123/LocalCache/Roaming/Claude/claude_desktop_config.json");
        let plain = p.config.join("Claude/claude_desktop_config.json");
        let one_library = r#"{ "mcpServers": { "archivist": { "command": "old.exe", "args": ["mcp", "D:/Comics"] } } }"#;
        let other = r#"{ "mcpServers": { "files": { "command": "npx" } } }"#;
        for (file, text) in [(&data, one_library), (&store, one_library), (&plain, other)] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        assert_eq!(
            p.claude_desktop(),
            vec![data.clone(), store.clone(), plain.clone()]
        );
        assert_eq!(
            state(&p, ClientId::ClaudeDesktop).connection,
            Connection::Outdated
        );

        connect(&p, &server(), ClientId::ClaudeDesktop).unwrap();
        let entry = |file: &Path| {
            serde_json::from_slice::<Value>(&fs::read(file).unwrap()).unwrap()["mcpServers"]
                ["archivist"]
                .clone()
        };
        let set_up = json!({ "command": server().command, "args": ["mcp"] });
        assert_eq!(entry(&data), set_up, "the file Claude Desktop reads");
        assert_eq!(
            entry(&store),
            set_up,
            "an older copy that started Archivist"
        );
        assert_eq!(
            fs::read_to_string(&plain).unwrap(),
            other,
            "a copy without Archivist stays as it was"
        );
        assert_eq!(
            state(&p, ClientId::ClaudeDesktop).connection,
            Connection::Yes
        );
    }

    #[test]
    fn a_file_with_comments_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let p = places(dir.path());
        let file = p.config.join("Code/User/mcp.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let before = "{\n  // mine\n  \"servers\": {}\n}\n";
        fs::write(&file, before).unwrap();
        let err = connect(&p, &server(), ClientId::VsCode).unwrap_err();
        assert!(err.contains("left it alone"), "{err}");
        assert_eq!(fs::read_to_string(&file).unwrap(), before);
    }

    #[test]
    fn vs_code_and_cursor_files_are_created() {
        let dir = tempfile::tempdir().unwrap();
        let p = places(dir.path());
        connect(&p, &server(), ClientId::VsCode).unwrap();
        connect(&p, &server(), ClientId::Cursor).unwrap();
        let code: Value =
            serde_json::from_slice(&fs::read(p.config.join("Code/User/mcp.json")).unwrap())
                .unwrap();
        assert_eq!(code["servers"]["archivist"]["type"], "stdio");
        assert_eq!(state(&p, ClientId::VsCode).connection, Connection::Yes);
        assert_eq!(state(&p, ClientId::Cursor).connection, Connection::Yes);
    }

    #[test]
    fn codex_keeps_the_rest_of_its_settings() {
        let dir = tempfile::tempdir().unwrap();
        let p = places(dir.path());
        let file = p.home.join(".codex/config.toml");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            "# my settings\nmodel = \"gpt-5\"\n\n[mcp_servers.files]\ncommand = \"npx\"\n",
        )
        .unwrap();
        assert_eq!(state(&p, ClientId::Codex).connection, Connection::No);
        connect(&p, &server(), ClientId::Codex).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(
            text.starts_with("# my settings\nmodel = \"gpt-5\""),
            "{text}"
        );
        assert!(text.contains("[mcp_servers.files]"));
        assert!(text.contains("[mcp_servers.archivist]"), "{text}");
        assert_eq!(state(&p, ClientId::Codex).connection, Connection::Yes);
        // Again: still one entry.
        connect(&p, &server(), ClientId::Codex).unwrap();
        assert_eq!(
            fs::read_to_string(&file)
                .unwrap()
                .matches("[mcp_servers.archivist]")
                .count(),
            1
        );
    }

    #[test]
    fn found_clients_come_first() {
        let dir = tempfile::tempdir().unwrap();
        let p = places(dir.path());
        fs::create_dir_all(p.home.join(".cursor")).unwrap();
        let list = clients(&p, &server());
        let at = |id| list.iter().position(|c| c.id == id).unwrap();
        assert!(list[at(ClientId::Cursor)].found);
        assert!(at(ClientId::Cursor) < at(ClientId::ClaudeDesktop));
        assert!(at(ClientId::Cursor) < at(ClientId::VsCode));
    }
}
