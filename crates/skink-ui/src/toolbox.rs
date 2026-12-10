//! The code tools of `skink-tools` for agents and scripts, three ways:
//!
//! - `skink code TOOL ARGS...` on the command line;
//! - `skink mcp`, an MCP server on stdio (`claude mcp add skink -- skink mcp`);
//! - `call` from a `skink --embed` host.
//!
//! Inside one of Skink's terminal tabs (`SKINK_IPC` is set) the command line
//! and the MCP server ask the running editor, which answers from its open
//! buffers with its warm language servers and reloads what an edit changed.
//! Elsewhere they ask the project's code server (codeserver.rs), started on
//! first use, so many agents share one set of language servers; without
//! one they start the servers themselves.

use crate::handoff::{self, Reply, ToolAnswer, ToolCall};
use crate::{App, Tab};
use serde_json::{Value, json};
use skink_tools::{Held, Needs, Op, Outcome, Warmth, Workspace};
use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

/// Who is waiting for a tool's answer.
pub(crate) enum ToolSink {
    /// A `skink code` or `skink mcp` process in a terminal tab.
    Ipc(handoff::Conn),
    /// The `skink --embed` host, by request id.
    Embed(Value),
}

/// Tool runs in flight in the editor.
pub(crate) struct ToolJobs {
    tx: mpsc::Sender<(ToolSink, ToolAnswer, Vec<PathBuf>)>,
    rx: mpsc::Receiver<(ToolSink, ToolAnswer, Vec<PathBuf>)>,
    /// Answers for the embed host, sent with the next frame.
    pub embed: Vec<(Value, ToolAnswer)>,
}

impl Default for ToolJobs {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        ToolJobs {
            tx,
            rx,
            embed: Vec::new(),
        }
    }
}

pub(crate) fn answer(r: Result<Outcome, String>) -> (ToolAnswer, Vec<PathBuf>) {
    match r {
        Ok(o) => (
            ToolAnswer::Done {
                text: o.text,
                data: o.data,
            },
            o.changed,
        ),
        Err(e) => (ToolAnswer::Failed(e), Vec::new()),
    }
}

impl App {
    /// The editor's open files, for a tool: saved ones may be written.
    fn held_buffers(&self) -> Vec<(PathBuf, Held)> {
        (0..self.tabs.len())
            .filter_map(|i| self.doc_at(i))
            .filter_map(|d| {
                let path = d.editor.buffer.path()?.to_path_buf();
                let text = d.editor.buffer.text();
                Some(match d.editor.buffer.is_dirty() {
                    true => (path, Held::Unsaved(text)),
                    false => (path, Held::Saved(text)),
                })
            })
            .collect()
    }

    /// A tool asked of the running editor.
    pub(crate) fn tool_call(&mut self, call: ToolCall, sink: ToolSink) {
        let Some(tool) = skink_tools::tool(&call.tool) else {
            return self.tool_done(
                sink,
                ToolAnswer::Failed(format!("unknown tool {}", call.tool)),
                Vec::new(),
            );
        };
        if tool.needs == Needs::Editor {
            let r = self.editor_tool(tool.name, &call.args, &call.cwd);
            let (a, changed) = answer(r);
            return self.tool_done(sink, a, changed);
        }
        let op = match Op::from_json(tool.name, &call.args) {
            Ok(op) => op,
            Err(e) => return self.tool_done(sink, ToolAnswer::Failed(e), Vec::new()),
        };
        // Language servers: the editor's, started now if they were not.
        self.lsp_enabled = true;
        self.start_lsp_link();
        let slot = self.lsp.as_ref().map(crate::lsp::LspLink::provider_slot);
        let ws = Workspace::new(self.project_root(), call.cwd, None, Warmth::Warm)
            .with_held(self.held_buffers());
        let tx = self.tools.tx.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            // A link started a moment ago picks its provider on its thread.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let lsp = slot.and_then(|s| {
                loop {
                    if let Some((_, p)) = s.get() {
                        break Some(p.clone());
                    }
                    if std::time::Instant::now() > deadline {
                        break None;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            });
            let ws = ws.with_lsp(lsp);
            let (a, changed) = answer(ws.run(&op));
            let _ = tx.send((sink, a, changed));
            if let Some(w) = wake {
                w();
            }
        });
    }

    fn tool_done(&mut self, sink: ToolSink, a: ToolAnswer, changed: Vec<PathBuf>) {
        if !changed.is_empty() {
            // Show what the tool wrote: clean buffers reload now.
            self.check_disk(true);
        }
        match sink {
            ToolSink::Ipc(conn) => conn.reply(Reply::Tool(a)),
            ToolSink::Embed(id) => self.tools.embed.push((id, a)),
        }
    }

    /// Answers of tool runs that finished.
    pub(crate) fn poll_tools(&mut self) {
        let done: Vec<_> = self.tools.rx.try_iter().collect();
        for (sink, a, changed) in done {
            self.tool_done(sink, a, changed);
        }
    }

    /// Tools that act on the window.
    fn editor_tool(&mut self, name: &str, args: &Value, cwd: &Path) -> Result<Outcome, String> {
        match name {
            "open" => {
                let target = args
                    .get("target")
                    .and_then(Value::as_str)
                    .ok_or("open needs a target")?;
                let ws = Workspace::new(self.project_root(), cwd.to_path_buf(), None, Warmth::Warm)
                    .with_held(self.held_buffers());
                let (path, line, col) = ws.locate(target)?;
                self.open_also(&[skink_core::Location {
                    path: path.clone(),
                    line: Some(line + 1),
                    col: Some(col + 1),
                }]);
                let text = format!("opened {}:{}\n", ws.show_path(&path), line + 1);
                Ok(Outcome {
                    text,
                    data: json!({"path": path, "line": line + 1}),
                    changed: Vec::new(),
                })
            }
            "selection" => {
                let Some(Tab::Doc(_)) = self.tabs.get(self.active) else {
                    return Ok(Outcome {
                        text: "a terminal tab is in front\n".into(),
                        data: json!({}),
                        changed: Vec::new(),
                    });
                };
                let e = &self.doc.editor;
                let path = e.buffer.path().map(Path::to_path_buf);
                let (line, col) = (e.cursor.line + 1, e.cursor.col + 1);
                let selected = e.selected_text();
                let name = path
                    .as_deref()
                    .map_or_else(|| "(unsaved)".to_owned(), |p| p.display().to_string());
                let mut text = format!("{name}:{line}:{col}\n");
                if let Some(s) = &selected {
                    text.push_str(s);
                    if !s.ends_with('\n') {
                        text.push('\n');
                    }
                }
                Ok(Outcome {
                    text,
                    data: json!({"path": path, "line": line, "col": col, "selected": selected,
                                 "unsaved": e.buffer.is_dirty()}),
                    changed: Vec::new(),
                })
            }
            other => Err(format!("{other} is not an editor tool")),
        }
    }
}

// ---- outside the editor -----------------------------------------------------------

/// A workspace with Skink's own language servers, configured as the editor
/// would be (settings, packages) for the project around `cwd`.
pub(crate) fn headless(cwd: &Path) -> Workspace {
    let root = crate::find_project_root(cwd);
    Workspace::new(
        root.clone(),
        cwd.to_path_buf(),
        Some(headless_lsp(&root)),
        Warmth::Cold {
            since: std::time::Instant::now(),
        },
    )
}

/// Skink's own language servers for `root`, configured as the editor's
/// would be (settings, packages); started on first use.
pub(crate) fn headless_lsp(root: &Path) -> std::sync::Arc<dyn skink_lsp::LspProvider> {
    let mut app = App::new(
        skink_core::Editor::new(skink_core::Buffer::empty()),
        skink_config::Keymap::defaults(),
        skink_core::Backend::Local,
    );
    app.set_tree_root(root.to_path_buf(), false);
    let _ = app.load_user_config();
    app.load_packages();
    let opts = skink_host::ProviderOptions {
        languages: Some(app.lsp_languages()),
        ..Default::default()
    };
    skink_host::providers_with(root, |k| std::env::var(k).ok(), &opts).lsp
}

/// Where tools run from this process.
enum Runner {
    /// The Skink whose terminal this is.
    Editor {
        endpoint: handoff::Endpoint,
        token: String,
    },
    /// The project's code server, shared with every other run.
    Shared {
        endpoint: handoff::Endpoint,
        token: String,
        root: PathBuf,
    },
    /// Here, with servers started on first use.
    Here(Option<Box<Workspace>>),
}

impl Runner {
    fn new(cwd: &Path) -> Runner {
        if let Some((endpoint, token)) = handoff::Endpoint::from_env() {
            return Runner::Editor { endpoint, token };
        }
        let root = crate::find_project_root(cwd);
        let server = crate::codeserver::wanted()
            .then(|| crate::codeserver::connect(&root, crate::codeserver::Find::Running))
            .flatten();
        match server {
            Some((endpoint, token)) => Runner::Shared {
                endpoint,
                token,
                root,
            },
            None => Runner::Here(None),
        }
    }

    fn editor(&self) -> bool {
        matches!(self, Runner::Editor { .. })
    }

    fn run(&mut self, name: &str, args: &Value, cwd: &Path) -> ToolAnswer {
        let call = |token: &str| ToolCall {
            token: token.into(),
            tool: name.into(),
            args: args.clone(),
            cwd: cwd.to_path_buf(),
        };
        if let Runner::Editor { endpoint, token } = self {
            match handoff::ask(endpoint, &call(token)) {
                Ok(Reply::Tool(a)) => return a,
                // An older Skink, or it went away: run here instead.
                Ok(_) | Err(_) => *self = Runner::Here(None),
            }
        }
        if let Runner::Shared {
            endpoint,
            token,
            root,
        } = self
        {
            let mut asked = handoff::ask(endpoint, &call(token));
            if let Err(handoff::AskError::Unreachable(_)) = asked {
                // It stopped (idle, or killed): start another.
                let find = crate::codeserver::Find::Restart {
                    dead: token.clone(),
                };
                let again = crate::codeserver::connect(root, find);
                if let Some((e, t)) = again {
                    asked = handoff::ask(&e, &call(&t));
                    (*endpoint, *token) = (e, t);
                }
            }
            match asked {
                Ok(Reply::Tool(a)) => return a,
                // Running it again could apply an edit twice.
                Err(handoff::AskError::Lost(e)) => {
                    return ToolAnswer::Failed(format!(
                        "the code server stopped during the call: {e}"
                    ));
                }
                Ok(_) | Err(handoff::AskError::Unreachable(_)) => *self = Runner::Here(None),
            }
        }
        let tool = skink_tools::tool(name);
        if tool.is_some_and(|t| t.needs == Needs::Editor) {
            return ToolAnswer::Failed(format!(
                "{name} needs a running Skink: use it from one of Skink's terminal tabs"
            ));
        }
        let op = match Op::from_json(name, args) {
            Ok(op) => op,
            Err(e) => return ToolAnswer::Failed(e),
        };
        let Runner::Here(ws) = self else {
            unreachable!("the editor runner returned above")
        };
        let ws = ws.get_or_insert_with(|| Box::new(headless(cwd)));
        answer(ws.run(&op)).0
    }
}

/// `skink code TOOL ARGS... [--json]`.
pub fn code_main(args: &[String]) -> u8 {
    let Some((name, rest)) = args.split_first() else {
        print!("{}", skink_tools::help());
        return 0;
    };
    if matches!(name.as_str(), "--help" | "-h" | "help") {
        print!("{}", skink_tools::help());
        return 0;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    match (name.as_str(), rest) {
        // Hidden: the shared code server, started by the first run.
        ("--serve", [root]) => return crate::codeserver::serve_main(Path::new(root)),
        ("--stop", []) => {
            print!(
                "{}",
                crate::codeserver::stop(&crate::find_project_root(&cwd))
            );
            return 0;
        }
        _ => {}
    }
    let Some(tool) = skink_tools::tool(name) else {
        eprintln!("skink code: unknown tool {name} (skink code --help lists them)");
        return 2;
    };
    let json = rest.iter().any(|a| a == "--json");
    let rest: Vec<String> = rest.iter().filter(|a| *a != "--json").cloned().collect();
    let read_stdin = || {
        let mut s = String::new();
        (!std::io::stdin().is_terminal())
            .then(|| std::io::stdin().read_to_string(&mut s).ok())
            .flatten()
            .map(|_| s)
    };
    let args = match skink_tools::parse_args(tool, &rest, read_stdin) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("skink code: {e}");
            return 2;
        }
    };
    match Runner::new(&cwd).run(tool.name, &args, &cwd) {
        ToolAnswer::Done { text, data } => {
            match json {
                true => println!("{data}"),
                false => print!("{text}"),
            }
            0
        }
        ToolAnswer::Failed(e) => {
            eprintln!("skink code {}: {e}", tool.name);
            1
        }
    }
}

const MCP_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const MCP_INSTRUCTIONS: &str = "Skink's code tools. Prefer `outline` and `show` to reading whole files, `refs`/`def` to grep for symbols, `rename`/`replace`/`rewrite` to text edits: every edit answers with the problems it introduced or fixed. Targets are PATH#Name (Type::method), PATH:LINE#name or PATH:LINE:COL, 1-based.";

/// The answer to one MCP message, if it needs one.
fn mcp_answer(msg: &Value, runner: &mut Runner, cwd: &Path) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let p = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => {
            let asked = p
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let version = MCP_VERSIONS
                .iter()
                .find(|v| **v == asked)
                .unwrap_or(&MCP_VERSIONS[0]);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "skink", "version": env!("CARGO_PKG_VERSION")},
                "instructions": MCP_INSTRUCTIONS,
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => {
            let editor = runner.editor();
            let tools: Vec<Value> = skink_tools::TOOLS
                .iter()
                .filter(|t| editor || t.needs == Needs::Files)
                .map(|t| {
                    json!({"name": t.name, "description": t.about, "inputSchema": skink_tools::schema(t)})
                })
                .collect();
            Ok(json!({ "tools": tools }))
        }
        "tools/call" => {
            let name = p.get("name").and_then(Value::as_str).unwrap_or("");
            let args = p.get("arguments").cloned().unwrap_or(json!({}));
            match skink_tools::tool(name) {
                None => Err((-32602, format!("unknown tool {name}"))),
                Some(t) => Ok(match runner.run(t.name, &args, cwd) {
                    ToolAnswer::Done { text, .. } => {
                        json!({"content": [{"type": "text", "text": text}], "isError": false})
                    }
                    ToolAnswer::Failed(e) => {
                        json!({"content": [{"type": "text", "text": e}], "isError": true})
                    }
                }),
            }
        }
        m => Err((-32601, format!("unknown method {m}"))),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err((code, message)) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
    })
}

/// `skink mcp`: the tools as an MCP server on stdio.
pub fn mcp_main(_args: &[String]) -> u8 {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut runner = Runner::new(&cwd);
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => mcp_answer(&msg, &mut runner, &cwd),
            Err(e) => Some(json!({"jsonrpc": "2.0", "id": null,
                                  "error": {"code": -32700, "message": format!("parse error: {e}")}})),
        };
        if let Some(r) = reply
            && writeln!(out, "{r}").and_then(|()| out.flush()).is_err()
        {
            break;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// Ask the editor over its socket, pumping its loop until answered.
    fn ask_editor(a: &mut App, call: ToolCall) -> ToolAnswer {
        let handoff::ServerState::Listening(s) = &a.handoff else {
            panic!("no server")
        };
        let ep = s.endpoint.clone();
        let child = std::thread::spawn(move || handoff::ask(&ep, &call));
        let end = Instant::now() + Duration::from_secs(20);
        while !child.is_finished() && Instant::now() < end {
            a.poll_background();
            std::thread::sleep(Duration::from_millis(5));
        }
        match child.join().unwrap() {
            Ok(Reply::Tool(t)) => t,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn tools_asked_from_a_terminal_tab_use_the_editors_buffers_and_reload_what_they_write() {
        let d = std::env::temp_dir().join(format!("skink-toolipc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".git")).unwrap();
        let file = d.join("a.rs");
        std::fs::write(&file, "fn old() {}\nfn main() {\n    old();\n}\n").unwrap();
        let mut a = App::new(
            skink_core::Editor::new(skink_core::Buffer::empty()),
            skink_config::Keymap::defaults(),
            skink_core::Backend::Local,
        );
        a.open_path(&file);
        let server = handoff::Server::start_tcp(Arc::new(|| {})).unwrap();
        let token = server.token.clone();
        a.handoff = handoff::ServerState::Listening(server);
        let call = |tool: &str, args: Value| ToolCall {
            token: token.clone(),
            tool: tool.into(),
            args,
            cwd: d.clone(),
        };
        // What the user looks at.
        a.doc.editor.goto(Some(3), Some(5));
        let ToolAnswer::Done { text, .. } = ask_editor(&mut a, call("selection", json!({}))) else {
            panic!()
        };
        assert!(text.ends_with("a.rs:3:5\n"), "{text}");
        // An edit to a saved buffer: written, and the tab shows it.
        let rw = json!({"pattern": "old()", "to": "renewed()"});
        let ToolAnswer::Done { text, .. } = ask_editor(&mut a, call("rewrite", rw.clone())) else {
            panic!()
        };
        assert!(text.contains("changed 1 file: a.rs"), "{text}");
        assert!(
            a.doc.editor.buffer.text().contains("    renewed();"),
            "reloaded"
        );
        // Unsaved edits are read, never overwritten.
        a.doc.editor.goto(Some(1), Some(1));
        a.doc.editor.insert_text("// mine\n");
        let back = json!({"pattern": "renewed()", "to": "old()"});
        let ToolAnswer::Failed(e) = ask_editor(&mut a, call("rewrite", back)) else {
            panic!()
        };
        assert!(e.contains("unsaved edits in Skink"), "{e}");
        let ToolAnswer::Done { text, .. } =
            ask_editor(&mut a, call("outline", json!({"path": "a.rs"})))
        else {
            panic!()
        };
        assert!(
            text.contains("(rust, 5 lines)"),
            "the buffer, not the disk: {text}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn mcp_lists_the_tools_and_runs_them_here() {
        let d = std::env::temp_dir().join(format!("skink-mcp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".git")).unwrap();
        std::fs::write(
            d.join("a.py"),
            "class A:\n    def go(self):\n        pass\n",
        )
        .unwrap();
        let ws = Workspace::new(d.clone(), d.clone(), None, Warmth::Warm);
        let mut runner = Runner::Here(Some(Box::new(ws)));
        let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize",
                          "params":{"protocolVersion":"2025-03-26","capabilities":{}}});
        let r = mcp_answer(&init, &mut runner, &d).unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert!(
            mcp_answer(
                &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                &mut runner,
                &d
            )
            .is_none()
        );
        let list = mcp_answer(
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            &mut runner,
            &d,
        )
        .unwrap();
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(
            names.contains(&"refs") && !names.contains(&"selection"),
            "{names:?}"
        );
        let call = json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
                          "params":{"name":"outline","arguments":{"path":"a.py"}}});
        let r = mcp_answer(&call, &mut runner, &d).unwrap();
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("class A") && text.contains("  fn go"),
            "{text}"
        );
        assert_eq!(r["result"]["isError"], false);
        let bad = json!({"jsonrpc":"2.0","id":4,"method":"tools/call",
                         "params":{"name":"show","arguments":{"target":"a.py#nope"}}});
        let r = mcp_answer(&bad, &mut runner, &d).unwrap();
        assert_eq!(r["result"]["isError"], true);
        let _ = std::fs::remove_dir_all(&d);
    }
}
