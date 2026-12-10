use crate::{Held, Op, TOOLS, Warmth, Workspace, parse_args, tool};
use serde_json::json;
use skink_core::Backend;
use skink_lsp::{
    CompletionItem, Diagnostic, DocumentSymbol, FileEdit, FormattingOptions, Hover, Location,
    LspProvider, Position, Range, Result, ServerStatus, Severity, SignatureHelp, TextEdit,
    WorkspaceEdit,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let d = std::env::temp_dir().join(format!("skink-tools-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    for (p, t) in files {
        let f = d.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, t).unwrap();
    }
    d
}

fn ws(d: &Path, lsp: Option<Arc<dyn LspProvider>>) -> Workspace {
    Workspace::new(d.to_path_buf(), d.to_path_buf(), lsp, Warmth::Warm)
}

fn run(w: &Workspace, name: &str, args: serde_json::Value) -> std::result::Result<String, String> {
    w.run(&Op::from_json(name, &args)?).map(|o| o.text)
}

const LIB: &str = "/// A counter.\npub struct Counter {\n    n: u32,\n}\n\nimpl Counter {\n    pub fn new() -> Self {\n        Counter { n: 0 }\n    }\n\n    pub fn bump(&mut self) {\n        self.n += 1;\n    }\n}\n\nmod other {\n    pub fn new() {}\n}\n";

#[test]
fn outline_show_find_and_replace_need_no_server() {
    let d = project(
        "ts",
        &[
            ("src/lib.rs", LIB),
            (
                "src/main.rs",
                "fn main() {\n    let c = Counter::new();\n}\n",
            ),
        ],
    );
    let w = ws(&d, None);
    let o = run(&w, "outline", json!({"path": "src/lib.rs"})).unwrap();
    assert!(o.contains("2-4") && o.contains("struct Counter"), "{o}");
    assert!(o.contains("    fn bump"), "nested: {o}");
    // `new` is ambiguous in the file; the parent picks one.
    let e = run(&w, "show", json!({"target": "src/lib.rs#new"})).unwrap_err();
    assert!(
        e.contains("2 definitions") && e.contains("Counter::new") && e.contains("other::new"),
        "{e}"
    );
    let s = run(&w, "show", json!({"target": "src/lib.rs#Counter::new"})).unwrap();
    assert!(s.starts_with("src/lib.rs:7-9  fn new"), "{s}");
    assert!(
        s.contains("    8          Counter { n: 0 }"),
        "numbered: {s}"
    );
    // A line inside it works too, and the doc comment comes with a type.
    let s = run(&w, "show", json!({"target": "src/lib.rs:3"})).unwrap();
    assert!(s.contains("/// A counter."), "{s}");
    // Across the project.
    let f = run(&w, "find", json!({"name": "bump"})).unwrap();
    assert_eq!(f.trim(), "src/lib.rs:11  fn Counter::bump");
    let f = run(&w, "show", json!({"target": "#bump"})).unwrap();
    assert!(f.contains("self.n += 1"), "{f}");
    // Replace a definition: a dry run shows the diff, then it is written.
    let new = "    pub fn bump(&mut self) {\n        self.n += 2;\n    }";
    let diff = run(
        &w,
        "replace",
        json!({"target": "src/lib.rs#bump", "text": new, "dry_run": true}),
    )
    .unwrap();
    assert!(
        diff.contains("-        self.n += 1;") && diff.contains("+        self.n += 2;"),
        "{diff}"
    );
    assert_eq!(std::fs::read_to_string(d.join("src/lib.rs")).unwrap(), LIB);
    let done = run(
        &w,
        "replace",
        json!({"target": "src/lib.rs#bump", "text": new}),
    )
    .unwrap();
    assert!(done.contains("changed 1 file: src/lib.rs"), "{done}");
    assert_eq!(
        std::fs::read_to_string(d.join("src/lib.rs")).unwrap(),
        LIB.replace("+= 1", "+= 2")
    );
    // Edit exact text: it must be there, once, unless --all.
    let edit = |old: &str, all: bool| {
        run(
            &w,
            "edit",
            json!({"path": "src/lib.rs", "old": old, "new": "count", "all": all}),
        )
    };
    let e = edit("nope", false).unwrap_err();
    assert!(e.contains("not in the file"), "{e}");
    let e = edit("n:", false).unwrap_err();
    assert!(e.contains("2 times"), "{e}");
    assert!(
        edit("    n: u32", false)
            .unwrap()
            .contains("changed 1 file")
    );
    assert!(edit("self.n", true).unwrap().contains("changed 1 file"));
    let now = std::fs::read_to_string(d.join("src/lib.rs")).unwrap();
    assert!(
        now.contains("count,\n}") && now.matches("count += 2").count() == 1,
        "{now}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn structural_search_and_rewrite_across_files() {
    let d = project(
        "sg",
        &[
            ("a.rs", "fn a() { let v = x.unwrap_or(Vec::new()); }\n"),
            ("b/b.rs", "fn b() { y.unwrap_or(Vec::new()) }\n"),
            ("c.py", "x = 1\n"),
        ],
    );
    let w = ws(&d, None);
    let s = run(
        &w,
        "search",
        json!({"pattern": "$X.unwrap_or(Vec::new())", "lang": "rust"}),
    )
    .unwrap();
    assert!(
        s.starts_with("2 matches") && s.contains("b/b.rs:1:10"),
        "{s}"
    );
    let r = run(&w, "rewrite", json!({"pattern": "$X.unwrap_or(Vec::new())", "to": "$X.unwrap_or_default()", "lang": "rust"})).unwrap();
    assert!(r.contains("changed 2 files"), "{r}");
    assert_eq!(
        std::fs::read_to_string(d.join("b/b.rs")).unwrap(),
        "fn b() { y.unwrap_or_default() }\n"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// A server that knows one word: rename replaces it everywhere, and a file
/// containing `bad` has an error.
struct Fake {
    texts: Mutex<HashMap<PathBuf, String>>,
}

impl Fake {
    fn errors(&self, p: &Path) -> Vec<Diagnostic> {
        let texts = self.texts.lock().unwrap();
        let Some(t) = texts.get(p) else {
            return Vec::new();
        };
        t.lines()
            .enumerate()
            .filter(|(_, l)| l.contains("bad"))
            .map(|(i, _)| Diagnostic {
                range: Range {
                    start: Position::new(i, 0),
                    end: Position::new(i, 1),
                },
                severity: Severity::Error,
                message: "bad is not allowed".into(),
                source: Some("fake".into()),
                code: None,
                tags: vec![],
            })
            .collect()
    }
}

impl LspProvider for Fake {
    fn backend(&self) -> Backend {
        Backend::Local
    }
    fn status(&self, _: &Path) -> ServerStatus {
        ServerStatus::Ready("fake".into())
    }
    fn did_open(&self, p: &Path, t: &str) -> Result<()> {
        self.texts.lock().unwrap().insert(p.to_path_buf(), t.into());
        Ok(())
    }
    fn did_change(&self, p: &Path, t: &str) -> Result<()> {
        self.did_open(p, t)
    }
    fn did_save(&self, _: &Path) -> Result<()> {
        Ok(())
    }
    fn did_close(&self, p: &Path) -> Result<()> {
        self.texts.lock().unwrap().remove(p);
        Ok(())
    }
    fn hover(&self, _: &Path, _: Position) -> Result<Option<Hover>> {
        Ok(Some(Hover {
            text: "fn bump(&mut self)".into(),
            range: None,
        }))
    }
    fn definition(&self, p: &Path, _: Position) -> Result<Vec<Location>> {
        Ok(vec![Location {
            path: p.with_file_name("lib.rs"),
            range: Range {
                start: Position::new(10, 11),
                end: Position::new(10, 15),
            },
        }])
    }
    fn references(&self, p: &Path, at: Position, _: bool) -> Result<Vec<Location>> {
        Ok(self.uses(&self.word_at(p, at)))
    }
    fn completion(&self, _: &Path, _: Position) -> Result<Vec<CompletionItem>> {
        Ok(vec![])
    }
    fn rename(&self, p: &Path, at: Position, new: &str) -> Result<Option<WorkspaceEdit>> {
        let word = self.word_at(p, at);
        let mut files: Vec<FileEdit> = Vec::new();
        for l in self.uses(&word) {
            let edit = TextEdit {
                range: l.range,
                new_text: new.into(),
            };
            match files.iter_mut().find(|f| f.path == l.path) {
                Some(f) => f.edits.push(edit),
                None => files.push(FileEdit {
                    path: l.path,
                    edits: vec![edit],
                }),
            }
        }
        Ok(Some(WorkspaceEdit { files, ops: vec![] }))
    }
    fn formatting(&self, _: &Path, _: FormattingOptions) -> Result<Vec<TextEdit>> {
        Ok(vec![])
    }
    fn signature_help(&self, _: &Path, _: Position) -> Result<Option<SignatureHelp>> {
        Ok(None)
    }
    fn document_symbols(&self, _: &Path) -> Result<Vec<DocumentSymbol>> {
        Ok(vec![])
    }
    fn diagnostics(&self, p: &Path) -> Vec<Diagnostic> {
        self.errors(p)
    }
}

impl Fake {
    fn word_at(&self, p: &Path, at: Position) -> String {
        let texts = self.texts.lock().unwrap();
        let line = texts[p].lines().nth(at.line).unwrap_or_default().to_owned();
        line.chars()
            .skip(at.col)
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect()
    }

    fn uses(&self, word: &str) -> Vec<Location> {
        let texts = self.texts.lock().unwrap();
        let mut out = Vec::new();
        for (p, t) in texts.iter() {
            for (i, l) in t.lines().enumerate() {
                if let Some(c) = crate::text::word_col(l, word) {
                    out.push(Location {
                        path: p.clone(),
                        range: Range {
                            start: Position::new(i, c),
                            end: Position::new(i, c + word.len()),
                        },
                    });
                }
            }
        }
        out
    }
}

#[test]
fn server_answers_come_with_their_lines_and_edits_report_new_problems() {
    let main = "fn main() {\n    let mut c = Counter::new();\n    c.bump();\n}\n";
    let d = project("lsp", &[("src/lib.rs", LIB), ("src/main.rs", main)]);
    let fake = Arc::new(Fake {
        texts: Mutex::new(HashMap::new()),
    });
    // The editor holds main.rs (saved): the server already knows it.
    fake.did_open(&d.join("src/main.rs"), main).unwrap();
    let w =
        ws(&d, Some(fake.clone())).with_held([(d.join("src/main.rs"), Held::Saved(main.into()))]);
    let refs = run(&w, "refs", json!({"target": "src/lib.rs#bump"})).unwrap();
    assert!(refs.starts_with("2 references to `bump`"), "{refs}");
    // Each use says which function it is in.
    assert!(refs.contains("src/main.rs:3:7  [main] c.bump();"), "{refs}");
    let def = run(&w, "def", json!({"target": "src/main.rs:3#bump"})).unwrap();
    assert!(
        def.contains("src/lib.rs:11:12  [Counter] pub fn bump(&mut self) {"),
        "{def}"
    );
    // A rename that introduces a problem says so.
    let r = run(
        &w,
        "rename",
        json!({"target": "src/lib.rs#bump", "to": "bad_bump"}),
    )
    .unwrap();
    assert!(r.contains("changed 2 files"), "{r}");
    assert!(
        r.contains("2 new problems")
            && r.contains("src/main.rs:3:1 error: bad is not allowed [fake]"),
        "{r}"
    );
    assert!(
        std::fs::read_to_string(d.join("src/main.rs"))
            .unwrap()
            .contains("c.bad_bump();")
    );
    // Fixing it says that too.
    let r = run(
        &w,
        "rename",
        json!({"target": "src/lib.rs#bad_bump", "to": "step"}),
    )
    .unwrap();
    assert!(r.contains("no new problems (2 fixed)"), "{r}");
    // A file with unsaved edits in the editor is never written.
    let w = ws(&d, Some(fake)).with_held([(
        d.join("src/main.rs"),
        Held::Unsaved("fn main() {}\n".into()),
    )]);
    let e = run(
        &w,
        "rewrite",
        json!({"pattern": "c.step()", "to": "c.go()", "paths": ["src"]}),
    );
    assert!(
        e.is_ok_and(|t| t == "nothing to change\n"),
        "the editor's text is read"
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn map_show_insert_and_forgiving_edits_need_no_server() {
    let py = "class C:\n    def m(self):\n        pass\n";
    let d = project("nav", &[("src/lib.rs", LIB), ("tool.py", py)]);
    let w = ws(&d, None);
    let m = run(&w, "map", json!({})).unwrap();
    assert!(
        m.contains(
            "src/lib.rs (18 lines): struct Counter, impl Counter { new, bump }, mod other { new }"
        ),
        "{m}"
    );
    assert!(m.contains("tool.py (3 lines): class C { m }"), "{m}");
    let s = run(
        &w,
        "show",
        json!({"target": "src/lib.rs#Counter::bump", "also": ["tool.py#m", "x.rs#y"]}),
    )
    .unwrap();
    assert!(
        s.contains("fn bump") && s.contains("def m(self)") && s.contains("x.rs#y: "),
        "{s}"
    );
    // A method into the impl, at its members' indentation.
    run(
        &w,
        "insert",
        json!({"target": "src/lib.rs:6", "at": "into",
        "text": "pub fn reset(&mut self) {\n    self.n = 0;\n}"}),
    )
    .unwrap();
    let lib = std::fs::read_to_string(d.join("src/lib.rs")).unwrap();
    assert!(
        lib.contains("        self.n += 1;\n    }\n\n    pub fn reset(&mut self) {\n        self.n = 0;\n    }\n}\n"),
        "{lib}"
    );
    run(
        &w,
        "insert",
        json!({"target": "tool.py#C", "at": "into", "text": "def k(self):\n    return 1"}),
    )
    .unwrap();
    let t = std::fs::read_to_string(d.join("tool.py")).unwrap();
    assert!(
        t.ends_with("        pass\n\n    def k(self):\n        return 1\n"),
        "{t}"
    );
    // Old text off by indentation: used, since it matches once.
    let o = run(
        &w,
        "edit",
        json!({"path": "tool.py", "old": "def k(self):\n    return 1",
        "new": "def k(self):\n    return 2"}),
    )
    .unwrap();
    assert!(o.starts_with("matched ignoring indentation"), "{o}");
    let t = std::fs::read_to_string(d.join("tool.py")).unwrap();
    assert!(t.contains("    def k(self):\n        return 2\n"), "{t}");
    // Not there at all: the closest lines come back to copy from.
    let e = run(
        &w,
        "edit",
        json!({"path": "tool.py", "old": "def k(selff):", "new": "x"}),
    )
    .unwrap_err();
    assert!(
        e.contains("closest") && e.contains("    5      def k(self):"),
        "{e}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn signature_moves_arguments_at_every_call_and_move_carries_a_definition() {
    let lib = "pub struct S;\n\nimpl S {\n    pub fn put(&self, a: u32, b: &str) {}\n}\n\npub fn helper() {}\n";
    let main = "fn main() {\n    let s = S;\n    s.put(1, \"x\");\n    S::put(&s, 2, \"y\");\n    let f = S::put;\n}\n";
    let d = project("sig", &[("src/lib.rs", lib), ("src/main.rs", main)]);
    let fake = Arc::new(Fake {
        texts: Mutex::new(HashMap::new()),
    });
    for (p, t) in [("src/lib.rs", lib), ("src/main.rs", main)] {
        fake.did_open(&d.join(p), t).unwrap();
    }
    let w = ws(&d, Some(fake.clone()));
    let o = run(
        &w,
        "signature",
        json!({"target": "src/lib.rs#put", "params": "b, a, loud: bool := false"}),
    )
    .unwrap();
    assert!(
        o.starts_with("the definition and 2 calls; 1 to change by hand:"),
        "{o}"
    );
    assert!(
        o.contains("src/main.rs:5:16  let f = S::put;  (not a call)"),
        "{o}"
    );
    let lib2 = std::fs::read_to_string(d.join("src/lib.rs")).unwrap();
    assert!(
        lib2.contains("pub fn put(&self, b: &str, a: u32, loud: bool) {}"),
        "{lib2}"
    );
    let main2 = std::fs::read_to_string(d.join("src/main.rs")).unwrap();
    assert!(main2.contains("s.put(\"x\", 1, false);"), "{main2}");
    assert!(main2.contains("S::put(&s, \"y\", 2, false);"), "{main2}");
    assert!(
        run(
            &w,
            "signature",
            json!({"target": "src/lib.rs#put", "params": "c"})
        )
        .is_err()
    );
    // Callers without a call hierarchy: the references that are calls.
    fake.did_change(&d.join("src/main.rs"), &main2).unwrap();
    fake.did_change(&d.join("src/lib.rs"), &lib2).unwrap();
    let c = run(&w, "callers", json!({"target": "src/lib.rs#put"})).unwrap();
    assert!(
        c.starts_with("1 caller of `put`\nsrc/main.rs:1:4  main\n  3:7  s.put("),
        "{c}"
    );
    // A definition to a new file, and a whole file.
    let o = run(
        &w,
        "move",
        json!({"from": "src/lib.rs#helper", "to": "src/util.rs"}),
    )
    .unwrap();
    assert!(o.starts_with("moved `helper` to src/util.rs"), "{o}");
    assert_eq!(
        std::fs::read_to_string(d.join("src/util.rs")).unwrap(),
        "pub fn helper() {}\n"
    );
    let lib3 = std::fs::read_to_string(d.join("src/lib.rs")).unwrap();
    assert!(!lib3.contains("helper") && lib3.ends_with("}\n"), "{lib3}");
    std::fs::create_dir_all(d.join("src/more")).unwrap();
    let o = run(&w, "move", json!({"from": "src/util.rs", "to": "src/more"})).unwrap();
    assert!(
        o.starts_with("moved src/util.rs -> src/more/util.rs"),
        "{o}"
    );
    assert!(d.join("src/more/util.rs").is_file() && !d.join("src/util.rs").exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn shared_servers_get_the_disk_text_and_close_files_after_the_last_run() {
    let d = project("shared", &[("src/lib.rs", LIB)]);
    let fake = Arc::new(Fake {
        texts: Mutex::new(HashMap::new()),
    });
    let mut shared = crate::Shared::new();
    shared.since =
        (shared.since.checked_sub(std::time::Duration::from_secs(60))).unwrap_or(shared.since);
    let lib = d.join("src/lib.rs");
    let text = |f: &Fake| f.texts.lock().unwrap().get(&lib).cloned();
    let a = ws(&d, Some(fake.clone())).sharing(&shared);
    let b = ws(&d, Some(fake.clone())).sharing(&shared);
    run(&a, "hover", json!({"target": "src/lib.rs#bump"})).unwrap();
    run(&b, "hover", json!({"target": "src/lib.rs#bump"})).unwrap();
    // Another agent edits the file: the next run sends what is on disk.
    std::fs::write(&lib, LIB.replace("n += 1", "n += 2")).unwrap();
    run(&b, "hover", json!({"target": "src/lib.rs#bump"})).unwrap();
    assert!(text(&fake).unwrap().contains("n += 2"));
    drop(a);
    assert!(text(&fake).is_some(), "b still uses it");
    drop(b);
    assert_eq!(text(&fake), None, "closed: the server reads the disk again");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_command_line_and_mcp_share_one_table() {
    let t = tool("rewrite").unwrap();
    let args: Vec<String> = [
        "$A.len() == 0",
        "$A.is_empty()",
        "src",
        "tests",
        "--lang",
        "rust",
        "--dry-run",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let v = parse_args(t, &args, || None).unwrap();
    assert_eq!(
        v,
        json!({"pattern": "$A.len() == 0", "to": "$A.is_empty()", "paths": ["src", "tests"],
               "lang": "rust", "dry_run": true})
    );
    assert!(!Op::from_json("rewrite", &v).unwrap().edits());
    // `replace` reads the new source from stdin when it is left out.
    let v = parse_args(tool("replace").unwrap(), &["a.rs#f".into()], || {
        Some("fn f() {}".into())
    })
    .unwrap();
    assert_eq!(v["text"], "fn f() {}");
    assert!(parse_args(tool("refs").unwrap(), &[], || None).is_err());
    // Every tool that runs on files is an op.
    for t in TOOLS.iter().filter(|t| t.needs == crate::Needs::Files) {
        let empty = crate::schema(t);
        assert_eq!(empty["type"], "object", "{}", t.name);
        if let Err(e) = Op::from_json(t.name, &json!({})) {
            assert!(!e.contains("unknown variant"), "{} is an op: {e}", t.name);
        }
    }
}
