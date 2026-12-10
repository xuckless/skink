//! Finding the way: uses grouped by file with the definition they are in,
//! callers and callees, implementations, the project map, several
//! definitions in one call. Answers are short so agents read less.

use super::*;
use skink_lsp::{Call, CallWay, GotoKind, LspError, Range};
use skink_syntax::calls::{NameUse, name_use};

/// A file read once per answer, with its definitions.
pub(super) struct FileView {
    pub(super) text: String,
    pub(super) symbols: Vec<Symbol>,
}

/// Files read for one answer.
#[derive(Default)]
pub(super) struct Views(HashMap<PathBuf, FileView>);

impl Views {
    pub(super) fn get(&mut self, ws: &Workspace, p: &Path) -> &FileView {
        self.0.entry(p.to_path_buf()).or_insert_with(|| {
            let text = ws.text(p).unwrap_or_default();
            let symbols = language_for_path(p)
                .map(|l| skink_syntax::outline(l, &text))
                .unwrap_or_default();
            FileView { text, symbols }
        })
    }
}

/// The definition `pos` is inside, qualified (not the one it names).
pub(super) fn enclosing(symbols: &[Symbol], pos: Position) -> Option<&Symbol> {
    symbols
        .iter()
        .filter(|s| s.first_line <= pos.line && pos.line <= s.last_line)
        .filter(|s| (s.name_line, s.name_col) != (pos.line, pos.col))
        .max_by_key(|s| s.depth)
}

/// `[Type::method] ` for a line inside it.
fn label(symbols: &[Symbol], pos: Position) -> String {
    enclosing(symbols, pos).map_or_else(String::new, |s| format!("[{}] ", qualified(symbols, s)))
}

/// What the map prints for a definition: functions by name, the rest with
/// their kind.
fn short(s: &Symbol) -> String {
    match s.kind {
        "fn" => s.name.clone(),
        k => format!("{k} {}", s.name),
    }
}

/// `a, struct B { c, d }`: the definitions under `parent`, `levels` deep.
fn nested(symbols: &[Symbol], parent: Option<&Symbol>, levels: usize) -> String {
    let depth = parent.map_or(0, |p| p.depth + 1);
    symbols
        .iter()
        .filter(|s| s.depth == depth)
        .filter(|s| {
            parent.is_none_or(|p| p.first_line <= s.first_line && s.last_line <= p.last_line)
        })
        .map(|s| {
            let inner = match levels > 1 {
                true => nested(symbols, Some(s), levels - 1),
                false => String::new(),
            };
            match inner.is_empty() {
                true => short(s),
                false => format!("{} {{ {inner} }}", short(s)),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn plural(n: usize, one: &str, many: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    }
}

impl Workspace {
    /// Locations under their file, each with the definition it is in.
    pub(super) fn locations(
        &self,
        locs: &[Location],
        // (one, many), then what they are of
        noun: (&str, &str),
        of: &str,
        limit: usize,
    ) -> Result<Outcome, String> {
        let mut locs = locs.to_vec();
        locs.sort_by(|a, b| {
            (&a.path, a.range.start.line, a.range.start.col).cmp(&(
                &b.path,
                b.range.start.line,
                b.range.start.col,
            ))
        });
        locs.dedup();
        let files = {
            let mut f: Vec<&PathBuf> = locs.iter().map(|l| &l.path).collect();
            f.dedup();
            f.len()
        };
        let mut out = format!("{} {of}", plural(locs.len(), noun.0, noun.1));
        if files > 1 {
            out.push_str(&format!(" in {files} files"));
        }
        out.push('\n');
        let mut views = Views::default();
        let mut data = Vec::new();
        let shown = &locs[..locs.len().min(limit)];
        for group in shown.chunk_by(|a, b| a.path == b.path) {
            let path = self.show_path(&group[0].path);
            let v = views.get(self, &group[0].path);
            let one = group.len() == 1;
            if !one {
                out.push_str(&format!("{path}\n"));
            }
            for l in group {
                let p = l.range.start;
                let line = text::line(&v.text, p.line).trim();
                let inside = enclosing(&v.symbols, p).map(|s| qualified(&v.symbols, s));
                let at = format!("{}:{}", p.line + 1, p.col + 1);
                let lab = label(&v.symbols, p);
                match one {
                    true => out.push_str(&format!("{path}:{at}  {lab}{line}\n")),
                    false => out.push_str(&format!("  {at}  {lab}{line}\n")),
                }
                data.push(json!({"at": format!("{path}:{at}"), "in": inside, "line": line}));
            }
        }
        if locs.len() > limit {
            out.push_str(&format!(
                "... {} more (raise --limit)\n",
                locs.len() - limit
            ));
        }
        Ok(Outcome::new(
            out,
            json!({ "locations": data, "total": locs.len() }),
        ))
    }

    /// Callers (incoming) or callees (outgoing) of the function at `target`.
    pub(super) fn calls(
        &self,
        target: &str,
        way: CallWay,
        limit: usize,
    ) -> Result<Outcome, String> {
        let s = self.resolve(target)?;
        self.sync(&s.path, &s.text)?;
        let lsp = self.lsp(&s.path)?;
        let pos = Position::new(s.line, s.col);
        let name = s.name_or(&s.text);
        let what = match way {
            CallWay::Incoming => format!("of `{name}`"),
            CallWay::Outgoing => format!("by `{name}`"),
        };
        let calls = match (lsp.calls(&s.path, pos, way), way) {
            (Ok(c), _) if !c.is_empty() => c,
            // Servers without a call hierarchy (zls, ...): callers from the
            // references that are calls.
            (Err(LspError::Unsupported(_)), CallWay::Incoming) => {
                let refs = self.asking(|| {
                    lsp.references(&s.path, pos, false)
                        .map_err(|e| e.to_string())
                })?;
                self.callers_from(&refs)
            }
            // Empty, or failed: cold servers are asked again for a while.
            _ => self.asking(|| lsp.calls(&s.path, pos, way).map_err(|e| e.to_string()))?,
        };
        self.call_list(&calls, &what, way, limit)
    }

    /// Callers grouped from references: the calls among them, by the
    /// definition each is in.
    fn callers_from(&self, refs: &[Location]) -> Vec<Call> {
        let mut views = Views::default();
        let mut out: Vec<Call> = Vec::new();
        for r in refs {
            let Some(lang) = language_for_path(&r.path) else {
                continue;
            };
            let v = views.get(self, &r.path);
            let byte = text::offset(&v.text, r.range.start.line, r.range.start.col);
            if !matches!(name_use(lang, &v.text, byte), NameUse::Call(_)) {
                continue;
            }
            let (name, at) = match enclosing(&v.symbols, r.range.start) {
                Some(s) => (
                    qualified(&v.symbols, s),
                    Position::new(s.name_line, s.name_col),
                ),
                None => ("(top level)".to_owned(), r.range.start),
            };
            let at = Location {
                path: r.path.clone(),
                range: Range { start: at, end: at },
            };
            match out.iter_mut().find(|c| c.at == at) {
                Some(c) => c.sites.push(r.clone()),
                None => out.push(Call {
                    name,
                    detail: None,
                    at,
                    sites: vec![r.clone()],
                }),
            }
        }
        out
    }

    fn call_list(
        &self,
        calls: &[Call],
        what: &str,
        way: CallWay,
        limit: usize,
    ) -> Result<Outcome, String> {
        let mut calls = calls.to_vec();
        calls.sort_by(|a, b| {
            (&a.at.path, a.at.range.start.line).cmp(&(&b.at.path, b.at.range.start.line))
        });
        let noun = match way {
            CallWay::Incoming => ("caller", "callers"),
            CallWay::Outgoing => ("function called", "functions called"),
        };
        let mut out = format!("{} {what}\n", plural(calls.len(), noun.0, noun.1));
        let mut views = Views::default();
        let mut data = Vec::new();
        for c in calls.iter().take(limit) {
            let home = self.show_path(&c.at.path);
            let p = c.at.range.start;
            out.push_str(&format!(
                "{home}:{}:{}  {}\n",
                p.line + 1,
                p.col + 1,
                c.name
            ));
            let mut sites = Vec::new();
            for site in &c.sites {
                let v = views.get(self, &site.path);
                let sp = site.range.start;
                let line = text::line(&v.text, sp.line).trim().to_owned();
                let at = match site.path == c.at.path {
                    true => format!("{}:{}", sp.line + 1, sp.col + 1),
                    false => format!(
                        "{}:{}:{}",
                        self.show_path(&site.path),
                        sp.line + 1,
                        sp.col + 1
                    ),
                };
                out.push_str(&format!("  {at}  {line}\n"));
                sites.push(json!({"at": at, "line": line}));
            }
            data.push(json!({"name": c.name, "detail": c.detail,
                "at": format!("{home}:{}:{}", p.line + 1, p.col + 1), "calls": sites}));
        }
        if calls.len() > limit {
            out.push_str(&format!(
                "... {} more (raise --limit)\n",
                calls.len() - limit
            ));
        }
        Ok(Outcome::new(
            out,
            json!({ "calls": data, "total": calls.len() }),
        ))
    }

    /// Implementations of the trait, interface or method at `target`.
    pub(super) fn impls(&self, target: &str, limit: usize) -> Result<Outcome, String> {
        let s = self.resolve(target)?;
        self.sync(&s.path, &s.text)?;
        let lsp = self.lsp(&s.path)?;
        let pos = Position::new(s.line, s.col);
        let locs = self.asking(|| {
            lsp.goto(GotoKind::Implementation, &s.path, pos)
                .map_err(|e| e.to_string())
        })?;
        self.locations(
            &locs,
            ("implementation", "implementations"),
            &format!("of `{}`", s.name_or(&s.text)),
            limit,
        )
    }

    /// Each file's definitions on one line: `files` of them, else as many
    /// as fit in a few thousand tokens (always one).
    pub(super) fn map(
        &self,
        paths: &[String],
        depth: usize,
        files: Option<usize>,
    ) -> Result<Outcome, String> {
        const CHARS: usize = 12_000;
        let mut out = String::new();
        let mut data = Vec::new();
        let mut left = 0;
        for p in self.files(paths) {
            let Some(lang) = language_for_path(&p) else {
                continue;
            };
            if files.is_some_and(|n| data.len() >= n) {
                // Counted, not read.
                left += 1;
                continue;
            }
            let Ok(text) = self.text(&p) else { continue };
            let symbols = skink_syntax::outline(lang, &text);
            if symbols.is_empty() {
                continue;
            }
            let line = format!(
                "{} ({} lines): {}\n",
                self.show_path(&p),
                text.lines().count(),
                nested(&symbols, None, depth.max(1))
            );
            if files.is_none() && !data.is_empty() && out.len() + line.len() > CHARS {
                left += 1;
                continue;
            }
            out.push_str(&line);
            data.push(
                json!({"path": self.show_path(&p), "lines": text.lines().count(),
                "definitions": nested(&symbols, None, depth.max(1))}),
            );
        }
        if out.is_empty() && left == 0 {
            out.push_str("no source files here\n");
        }
        if left > 0 {
            out.push_str(&format!(
                "... {} more (name a folder, or raise --limit)\n",
                plural(left, "file", "files")
            ));
        }
        Ok(Outcome::new(out, json!({ "files": data, "left": left })))
    }

    /// `show` for several targets; one that fails says why in its place.
    pub(super) fn show_all(&self, targets: &[&str]) -> Result<Outcome, String> {
        if let [one] = targets {
            return self.show(one);
        }
        let mut out = String::new();
        let mut data = Vec::new();
        for t in targets {
            match self.show(t) {
                Ok(o) => {
                    out.push_str(&o.text);
                    data.push(o.data);
                }
                Err(e) => {
                    out.push_str(&format!("{t}: {e}\n"));
                    data.push(json!({ "target": t, "error": e }));
                }
            }
        }
        Ok(Outcome::new(out, json!({ "shown": data })))
    }
}
