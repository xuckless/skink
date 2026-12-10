//! Code tools for agents and scripts. They do what agents otherwise do with
//! `cat`, `grep`, `sed` and a compiler run:
//!
//! - **outline** a file, **show** one definition, **find** definitions by
//!   name across the project (tree-sitter, no server needed);
//! - **def**, **refs** and **hover** through the language servers;
//! - **rename**, **replace** a definition, structural **rewrite** and
//!   **format**: each edit answers with the problems it introduced or fixed;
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
    Outline {
        path: String,
    },
    Show {
        target: String,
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
            | Op::Edit { dry_run, .. }
            | Op::Rewrite { dry_run, .. }
            | Op::Format { dry_run, .. } => !dry_run,
            _ => false,
        }
    }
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
        name: "outline",
        about: "The definitions in a file (functions, types, classes) with their line ranges. Read this instead of the whole file.",
        params: &[pos("path", Kind::Text, "the file")],
        needs: Needs::Files,
    },
    Tool {
        name: "show",
        about: "The source of one definition, with its doc comment, numbered.",
        params: &[pos("target", Kind::Text, TARGET)],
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
        name: "edit",
        about: "Replace exact text in a file: once (it must be unique there) or --all. Answers with new problems, so an edit and a compiler check are one step.",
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
    while let Some(a) = it.next() {
        if let Some(flag) = a.strip_prefix("--") {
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
            && p.name == "limit"
        {
            m.insert(p.name.into(), serde_json::json!(n.max(0.0) as u64));
        }
    }
    let mut stdin = Some(stdin);
    for p in t.params {
        if m.contains_key(p.name) || p.kind == Kind::Flag || p.kind == Kind::List {
            continue;
        }
        // New source may come on stdin: quoting code on a command line is
        // where shell scripts go wrong.
        if p.name == "text" || p.name == "new" {
            if let Some(mut text) = stdin.take().and_then(|f| f()) {
                // `echo` and here-documents end with a line break the old
                // text may not have.
                let old_ends = m
                    .get("old")
                    .and_then(Value::as_str)
                    .is_some_and(|o| o.ends_with('\n'));
                if p.name == "new" && !old_ends && text.ends_with('\n') {
                    text.pop();
                    if text.ends_with('\r') {
                        text.pop();
                    }
                }
                m.insert(p.name.into(), Value::String(text));
                continue;
            }
            return Err(format!(
                "{}: give the new text on stdin or with --{}",
                t.name, p.name
            ));
        }
        if p.required {
            return Err(format!("{}: missing {}", t.name, p.name.to_uppercase()));
        }
    }
    Ok(Value::Object(m))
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
         `skink mcp` offers the same tools over MCP.\n\n",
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
