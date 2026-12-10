//! Code tools for agents and scripts. They do what agents otherwise do with
//! `cat`, `grep`, `sed` and a compiler run:
//!
//! - **map** a project, **outline** a file, **show** definitions, **find**
//!   definitions by name across the project (tree-sitter, no server needed);
//! - **def**, **refs**, **callers**, **calls**, **impls** and **hover**
//!   through the language servers (uses come with the function they are in);
//! - **rename**, **signature** (parameters, and every call), **move** (a
//!   definition or a file, imports fixed), **replace** or **insert** a
//!   definition, **edit** text, structural **rewrite** and **format**: each
//!   edit answers with the problems it introduced or fixed;
//! - **search** by syntax pattern (ast-grep), **diagnostics** for files.
//!
//! One [`Tool`] table drives the command line (`skink code ...`), the MCP
//! server (`skink mcp`) and the help text. Ops run on a [`Workspace`]: files
//! on disk, plus the editor's open buffers and warm language servers when
//! Skink is running.

mod text;
mod workspace;

pub use workspace::{Held, Outcome, Shared, Warmth, Workspace};

use serde::Deserialize;
use serde_json::{Map, Value};

/// An operation, as JSON `{"op": "refs", "target": "src/lib.rs#App::new"}`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    Map {
        #[serde(default)]
        paths: Vec<String>,
        #[serde(default)]
        depth: Option<usize>,
        #[serde(default)]
        limit: Option<usize>,
    },
    Outline {
        path: String,
    },
    Show {
        target: String,
        #[serde(default)]
        also: Vec<String>,
    },
    Find {
        name: String,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    Def {
        target: String,
    },
    Refs {
        target: String,
        #[serde(default)]
        limit: Option<usize>,
    },
    Callers {
        target: String,
        #[serde(default)]
        limit: Option<usize>,
    },
    Calls {
        target: String,
        #[serde(default)]
        limit: Option<usize>,
    },
    Impls {
        target: String,
        #[serde(default)]
        limit: Option<usize>,
    },
    Hover {
        target: String,
    },
    Diagnostics {
        #[serde(default)]
        paths: Vec<String>,
        #[serde(default)]
        wait: Option<f64>,
    },
    Rename {
        target: String,
        to: String,
        #[serde(default)]
        dry_run: bool,
    },
    Replace {
        target: String,
        text: String,
        #[serde(default)]
        dry_run: bool,
    },
    Insert {
        target: String,
        text: String,
        #[serde(default)]
        at: InsertAt,
        #[serde(default)]
        dry_run: bool,
    },
    Signature {
        target: String,
        params: String,
        #[serde(default)]
        dry_run: bool,
    },
    Move {
        from: String,
        to: String,
        #[serde(default)]
        dry_run: bool,
    },
    Edit {
        path: String,
        old: String,
        new: String,
        #[serde(default)]
        all: bool,
        #[serde(default)]
        dry_run: bool,
    },
    Search {
        pattern: String,
        #[serde(default)]
        paths: Vec<String>,
        #[serde(default)]
        lang: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    Rewrite {
        pattern: String,
        to: String,
        #[serde(default)]
        paths: Vec<String>,
        #[serde(default)]
        lang: Option<String>,
        #[serde(default)]
        dry_run: bool,
    },
    Format {
        path: String,
        #[serde(default)]
        dry_run: bool,
    },
}

impl Op {
    /// An op from its tool name and arguments.
    pub fn from_json(name: &str, args: &Value) -> Result<Op, String> {
        let mut m = match args {
            Value::Object(m) => m.clone(),
            Value::Null => Map::new(),
            _ => return Err("arguments must be an object".into()),
        };
        m.insert("op".into(), Value::String(name.into()));
        serde_json::from_value(Value::Object(m)).map_err(|e| format!("{name}: {e}"))
    }

    /// Whether running it can change files.
    pub fn edits(&self) -> bool {
        match self {
            Op::Rename { dry_run, .. }
            | Op::Replace { dry_run, .. }
            | Op::Insert { dry_run, .. }
            | Op::Signature { dry_run, .. }
            | Op::Move { dry_run, .. }
            | Op::Edit { dry_run, .. }
            | Op::Rewrite { dry_run, .. }
            | Op::Format { dry_run, .. } => !dry_run,
            _ => false,
        }
    }
}

/// Where `insert` puts new source, next to a definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InsertAt {
    /// After it.
    #[default]
    After,
    /// Before it (and its doc comment).
    Before,
    /// At the end of its body (a method into a class or impl).
    Into,
}

/// What a parameter holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Number,
    Flag,
    /// The rest of the positional words.
    List,
}

/// How a parameter is given on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// In order, without a name.
    Positional,
    /// `--name value` (or `--name` for a flag).
    Named,
}

#[derive(Debug, Clone, Copy)]
pub struct Param {
    pub name: &'static str,
    pub kind: Kind,
    pub place: Place,
    pub required: bool,
    pub about: &'static str,
}

/// Where a tool can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Needs {
    /// Anywhere: files on disk, the editor's buffers when there is one.
    Files,
    /// Only with a running Skink (it acts on its window).
    Editor,
}

#[derive(Debug, Clone, Copy)]
pub struct Tool {
    pub name: &'static str,
    pub about: &'static str,
    pub params: &'static [Param],
    pub needs: Needs,
}

const fn pos(name: &'static str, kind: Kind, about: &'static str) -> Param {
    Param {
        name,
        kind,
        place: Place::Positional,
        required: true,
        about,
    }
}

const fn opt(name: &'static str, kind: Kind, about: &'static str) -> Param {
    Param {
        name,
        kind,
        place: Place::Named,
        required: false,
        about,
    }
}

const fn more(name: &'static str, about: &'static str) -> Param {
    Param {
        name,
        kind: Kind::List,
        place: Place::Positional,
        required: false,
        about,
    }
}

const TARGET: &str = "PATH#Name (also Type::method), PATH:LINE#name or PATH:LINE:COL; #Name alone searches the project";
const DRY: Param = opt("dry_run", Kind::Flag, "show the diff, change nothing");

/// Every tool, in the order help lists them.
pub const TOOLS: &[Tool] = &[
    Tool {
        name: "map",
        about: "The project at a glance: each file's definitions, nested (functions by name, other kinds named), in a few lines. Start here.",
        params: &[
            more("paths", "files or folders (default: the project)"),
            opt("depth", Kind::Number, "nesting shown (default 2)"),
            opt(
                "limit",
                Kind::Number,
                "at most this many files (default: as many as fit in about 12000 characters)",
            ),
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "outline",
        about: "The definitions in a file (functions, types, classes) with their line ranges. Read this instead of the whole file.",
        params: &[pos("path", Kind::Text, "the file")],
        needs: Needs::Files,
    },
    Tool {
        name: "show",
        about: "The source of definitions, with their doc comments, numbered. Several targets in one call.",
        params: &[
            pos("target", Kind::Text, TARGET),
            more("also", "more targets"),
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "find",
        about: "Where things named NAME are defined across the project (no language server needed).",
        params: &[
            pos("name", Kind::Text, "a name, or Type::method"),
            opt(
                "kind",
                Kind::Text,
                "only this kind: fn, struct, class, enum, trait, ...",
            ),
            opt("limit", Kind::Number, "at most this many (default 50)"),
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "def",
        about: "Where the symbol at TARGET is defined (language server).",
        params: &[pos("target", Kind::Text, TARGET)],
        needs: Needs::Files,
    },
    Tool {
        name: "refs",
        about: "Every use of the symbol at TARGET, with the line it is on (language server; no matches in comments or strings).",
        params: &[
            pos("target", Kind::Text, TARGET),
            opt("limit", Kind::Number, "at most this many (default 200)"),
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "callers",
        about: "The functions that call the one at TARGET, each with its call lines (language server).",
        params: &[
            pos("target", Kind::Text, TARGET),
            opt("limit", Kind::Number, "at most this many (default 100)"),
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "calls",
        about: "The functions the one at TARGET calls, with where (language server).",
        params: &[
            pos("target", Kind::Text, TARGET),
            opt("limit", Kind::Number, "at most this many (default 100)"),
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "impls",
        about: "Implementations of the trait, interface or method at TARGET (language server).",
        params: &[
            pos("target", Kind::Text, TARGET),
            opt("limit", Kind::Number, "at most this many (default 100)"),
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "hover",
        about: "The type and documentation of the symbol at TARGET (language server).",
        params: &[pos("target", Kind::Text, TARGET)],
        needs: Needs::Files,
    },
    Tool {
        name: "diagnostics",
        about: "Errors and warnings from the language servers for these files (default: the files open in Skink).",
        params: &[
            more("paths", "files"),
            opt(
                "wait",
                Kind::Number,
                "seconds to let the servers finish (default 3)",
            ),
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "rename",
        about: "Rename the symbol at TARGET everywhere it is used (language server). Answers with new problems.",
        params: &[
            pos("target", Kind::Text, TARGET),
            pos("to", Kind::Text, "the new name"),
            DRY,
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "replace",
        about: "Replace a whole definition (as `show` prints it, doc comment included) with new source. Answers with new problems.",
        params: &[
            pos("target", Kind::Text, TARGET),
            opt(
                "text",
                Kind::Text,
                "the new source (command line: read from stdin when left out)",
            ),
            DRY,
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "insert",
        about: "Add new source next to a definition: after it, before it, or into its body (a method into a class). Indented to fit. Answers with new problems.",
        params: &[
            pos("target", Kind::Text, TARGET),
            opt(
                "text",
                Kind::Text,
                "the new source (command line: read from stdin when left out)",
            ),
            opt("at", Kind::Text, "after (default), before or into"),
            DRY,
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "signature",
        about: "Change a function's parameters and every call to it (language server finds the calls). PARAMS is the new list: existing names in the new order (left out = removed; `a: u64` changes a's type), new ones as `SOURCE := VALUE`, VALUE going into every call. Answers with new problems.",
        params: &[
            pos("target", Kind::Text, TARGET),
            pos(
                "params",
                Kind::Text,
                "the new parameter list, e.g. 'b, a, verbose: bool := false'",
            ),
            DRY,
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "move",
        about: "Move a definition to another file (FROM is a TARGET; imports fixed with the language server's quick fixes), or move a file (FROM is a path; the servers update imports). Answers with what is left to fix.",
        params: &[
            pos("from", Kind::Text, "a TARGET, or a file"),
            pos(
                "to",
                Kind::Text,
                "the file (or folder, for a file) to move to",
            ),
            DRY,
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "edit",
        about: "Replace text in a file: once (it must be unique there) or --all. Text that differs only in indentation or line-end spaces still matches once, re-indented; with no match the answer shows the closest lines. Answers with new problems, so an edit and a compiler check are one step.",
        params: &[
            pos("path", Kind::Text, "the file"),
            Param {
                name: "old",
                kind: Kind::Text,
                place: Place::Named,
                required: true,
                about: "the text to replace, exactly as in the file",
            },
            opt(
                "new",
                Kind::Text,
                "what replaces it (command line: read from stdin when left out)",
            ),
            opt("all", Kind::Flag, "replace every occurrence"),
            DRY,
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "search",
        about: "Find code by syntax: `$X` matches one node, `$$$X` any number (ast-grep patterns), e.g. 'println!($$$A)'.",
        params: &[
            pos("pattern", Kind::Text, "code with $META variables"),
            more("paths", "files or folders (default: the project)"),
            opt(
                "lang",
                Kind::Text,
                "language of the pattern (default: each file's)",
            ),
            opt("limit", Kind::Number, "at most this many (default 200)"),
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "rewrite",
        about: "Rewrite every match of a syntax pattern, e.g. 'unwrap_or(Vec::new())' -> 'unwrap_or_default()'. Answers with new problems.",
        params: &[
            pos("pattern", Kind::Text, "code with $META variables"),
            pos(
                "to",
                Kind::Text,
                "the replacement, using the same $META names",
            ),
            more("paths", "files or folders (default: the project)"),
            opt(
                "lang",
                Kind::Text,
                "language of the pattern (default: each file's)",
            ),
            DRY,
        ],
        needs: Needs::Files,
    },
    Tool {
        name: "format",
        about: "Format a file with its language server's formatter.",
        params: &[pos("path", Kind::Text, "the file"), DRY],
        needs: Needs::Files,
    },
    Tool {
        name: "open",
        about: "Show a file (at a line, or a definition) in the running Skink.",
        params: &[pos("target", Kind::Text, TARGET)],
        needs: Needs::Editor,
    },
    Tool {
        name: "selection",
        about: "What the user is looking at in Skink: the file, the cursor and the selected text.",
        params: &[],
        needs: Needs::Editor,
    },
];

pub fn tool(name: &str) -> Option<&'static Tool> {
    TOOLS.iter().find(|t| t.name == name)
}

/// The JSON schema of a tool's arguments (for MCP).
pub fn schema(t: &Tool) -> Value {
    let mut props = Map::new();
    let mut required = Vec::new();
    for p in t.params {
        let ty = match p.kind {
            Kind::Text => serde_json::json!({"type": "string", "description": p.about}),
            Kind::Number => serde_json::json!({"type": "number", "description": p.about}),
            Kind::Flag => serde_json::json!({"type": "boolean", "description": p.about}),
            Kind::List => serde_json::json!({
                "type": "array", "items": {"type": "string"}, "description": p.about
            }),
        };
        props.insert(p.name.into(), ty);
        if p.required {
            required.push(Value::String(p.name.into()));
        }
    }
    serde_json::json!({"type": "object", "properties": props, "required": required})
}

/// `skink code NAME ARGS...` as JSON arguments. `stdin` supplies a required
/// text parameter that was left out (`replace`'s new source).
pub fn parse_args(
    t: &Tool,
    args: &[String],
    stdin: impl FnOnce() -> Option<String>,
) -> Result<Value, String> {
    let mut m = Map::new();
    let mut positional = t.params.iter().filter(|p| p.place == Place::Positional);
    let mut list: Option<(&'static str, Vec<Value>)> = None;
    let mut it = args.iter();
    let mut stdin = Some(stdin);
    // Text options read from a file or stdin.
    let mut read = Vec::new();
    while let Some(a) = it.next() {
        if let Some(flag) = a.strip_prefix("--") {
            // `--old-file PATH` (`-`: stdin) for any text option: multi-line
            // code needs no shell quoting.
            if let Some(p) = flag.strip_suffix("-file").and_then(|base| {
                let base = base.replace('-', "_");
                t.params
                    .iter()
                    .find(|p| p.name == base && p.kind == Kind::Text)
            }) {
                let path = it
                    .next()
                    .ok_or_else(|| format!("--{flag} needs a file (- for stdin)"))?;
                let text = match path.as_str() {
                    "-" => stdin
                        .take()
                        .and_then(|f| f())
                        .ok_or_else(|| format!("--{flag} -: nothing on stdin"))?,
                    _ => std::fs::read_to_string(path)
                        .map_err(|e| format!("--{flag} {path}: {e}"))?,
                };
                m.insert(p.name.into(), Value::String(text));
                read.push(p.name);
                continue;
            }
            let name = flag.replace('-', "_");
            let p = t
                .params
                .iter()
                .find(|p| p.name == name)
                .ok_or_else(|| format!("{}: unknown option --{flag}", t.name))?;
            let v = match p.kind {
                Kind::Flag => Value::Bool(true),
                Kind::Number => {
                    let s = it
                        .next()
                        .ok_or_else(|| format!("--{flag} needs a number"))?;
                    let n: f64 = s
                        .parse()
                        .map_err(|_| format!("--{flag}: not a number: {s}"))?;
                    serde_json::json!(n)
                }
                Kind::Text => Value::String(
                    it.next()
                        .ok_or_else(|| format!("--{flag} needs a value"))?
                        .clone(),
                ),
                Kind::List => Value::Array(
                    it.next()
                        .map(|s| Value::String(s.clone()))
                        .into_iter()
                        .collect(),
                ),
            };
            m.insert(p.name.into(), v);
            continue;
        }
        if let Some((_, items)) = &mut list {
            items.push(Value::String(a.clone()));
            continue;
        }
        match positional.next() {
            Some(p) if p.kind == Kind::List => {
                list = Some((p.name, vec![Value::String(a.clone())]))
            }
            Some(p) => {
                m.insert(p.name.into(), Value::String(a.clone()));
            }
            None => return Err(format!("{}: unexpected argument {a}", t.name)),
        }
    }
    if let Some((name, items)) = list {
        m.insert(name.into(), Value::Array(items));
    }
    // Numbers that must be whole.
    for p in t.params.iter().filter(|p| p.kind == Kind::Number) {
        if let Some(n) = m.get(p.name).and_then(Value::as_f64)
            && matches!(p.name, "limit" | "depth")
        {
            m.insert(p.name.into(), serde_json::json!(n.max(0.0) as u64));
        }
    }
    if read.contains(&"new")
        && let Some(Value::String(text)) = m.remove("new")
    {
        let text = line_end_as_old(&m, text);
        m.insert("new".into(), Value::String(text));
    }
    for p in t.params {
        if m.contains_key(p.name) || p.kind == Kind::Flag || p.kind == Kind::List {
            continue;
        }
        // New source may come on stdin: quoting code on a command line is
        // where shell scripts go wrong.
        if p.name == "text" || p.name == "new" {
            if let Some(text) = stdin.take().and_then(|f| f()) {
                let text = match p.name {
                    "new" => line_end_as_old(&m, text),
                    _ => text,
                };
                m.insert(p.name.into(), Value::String(text));
                continue;
            }
            return Err(format!(
                "{}: give the new text with --{n}, --{n}-file PATH or on stdin",
                t.name,
                n = p.name
            ));
        }
        if p.required {
            return Err(format!("{}: missing {}", t.name, p.name.to_uppercase()));
        }
    }
    Ok(Value::Object(m))
}

/// New text read from a file or stdin, which ends with a line break (`echo`,
/// here-documents, editors) that the old text may not have: then without it.
fn line_end_as_old(m: &Map<String, Value>, mut text: String) -> String {
    let old_ends = m
        .get("old")
        .and_then(Value::as_str)
        .is_some_and(|o| o.ends_with('\n'));
    if !old_ends && text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    text
}

/// `skink code --help`.
pub fn help() -> String {
    let mut out = String::from(
        "usage: skink code TOOL ARGS... [--json]\n\
         Code tools for agents and scripts. Inside a Skink terminal they use the\n\
         editor's open files and warm language servers. Elsewhere every run in a\n\
         project shares one code server that keeps the language servers warm\n\
         (started on first use, stops after 20 idle minutes; `skink code --stop`\n\
         stops it, SKINK_CODE_SERVER=off runs each call on its own).\n\
         `skink mcp` offers the same tools over MCP. Any text option can be read\n\
         from a file: --old-file PATH, --new-file PATH, --text-file PATH (- is\n\
         stdin), so multi-line code needs no quoting.\n\n",
    );
    for t in TOOLS {
        let args: Vec<String> = t
            .params
            .iter()
            .map(|p| match (p.place, p.kind, p.required) {
                (Place::Positional, Kind::List, _) => format!("[{}...]", p.name.to_uppercase()),
                (Place::Positional, _, _) => p.name.to_uppercase(),
                (Place::Named, Kind::Flag, _) => format!("[--{}]", p.name.replace('_', "-")),
                (Place::Named, _, _) => {
                    format!("[--{} {}]", p.name.replace('_', "-"), p.name.to_uppercase())
                }
            })
            .collect();
        out.push_str(&format!(
            "  {} {}\n      {}\n",
            t.name,
            args.join(" "),
            t.about
        ));
    }
    out.push_str(&format!(
        "\nTARGET: {TARGET}.\nLines and columns are 1-based.\n"
    ));
    out
}

#[cfg(test)]
mod tests;
