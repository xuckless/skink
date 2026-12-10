//! Refactorings across files: change a function's signature (its
//! parameters and every call), move a definition to another file (imports
//! fixed with the language server's quick fixes) or move a file (the
//! servers update imports). Every one answers with what is left to fix.

use super::*;
use skink_syntax::calls::{CallSite, NameUse, Params, name_use};

/// One parameter of the new list.
#[derive(Debug, Clone, PartialEq)]
enum Entry {
    /// An existing one (by index), its source changed when given.
    Keep { from: usize, source: Option<String> },
    /// A new one, and what every existing call passes for it (empty:
    /// nothing, it has a default).
    Add { source: String, value: String },
}

/// `a, b<C, D>, f(x, y)` split at the commas outside brackets and quotes.
fn split_top(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start, mut quote) = (0i32, 0, None::<char>);
    let mut prev = ' ';
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q && prev != '\\' => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '(' | '[' | '{' | '<') => depth += 1,
            // `->` and `=>` are no closing brackets.
            (None, '>') if matches!(prev, '-' | '=') => {}
            (None, ')' | ']' | '}' | '>') => depth -= 1,
            (None, ',') if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        prev = c;
    }
    out.push(&s[start..]);
    out.into_iter().filter(|p| !p.trim().is_empty()).collect()
}

/// The new parameter list, against the definition's parameters.
fn plan(spec: &str, params: &Params) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    for item in split_top(spec).into_iter().map(str::trim) {
        if let Some((source, value)) = item.rsplit_once(":=") {
            out.push(Entry::Add {
                source: source.trim().to_owned(),
                value: value.trim().to_owned(),
            });
            continue;
        }
        let exact = params.params.iter().position(|p| p.name == item);
        let named: Vec<usize> = params
            .params
            .iter()
            .enumerate()
            .filter(|(_, p)| text::word_col(item, &p.name).is_some())
            .map(|(i, _)| i)
            .collect();
        let entry = match (exact, named.as_slice()) {
            (Some(i), _) => Entry::Keep {
                from: i,
                source: None,
            },
            (None, [i]) => Entry::Keep {
                from: *i,
                source: Some(item.to_owned()),
            },
            (None, []) => {
                return Err(format!(
                    "`{item}`: no parameter by that name; a new one needs what existing calls pass: `{item} := VALUE`"
                ));
            }
            (None, _) => return Err(format!("`{item}` names more than one parameter")),
        };
        out.push(entry);
    }
    let kept: Vec<usize> = out
        .iter()
        .filter_map(|e| match e {
            Entry::Keep { from, .. } => Some(*from),
            Entry::Add { .. } => None,
        })
        .collect();
    if let Some(dup) = kept
        .iter()
        .find(|i| kept.iter().filter(|j| j == i).count() > 1)
    {
        return Err(format!("`{}` is listed twice", params.params[*dup].name));
    }
    // A receiver (`self`) stays first, whether it is listed or not.
    if params.params.first().is_some_and(|p| p.receiver) {
        match kept.iter().position(|&i| i == 0) {
            None => out.insert(
                0,
                Entry::Keep {
                    from: 0,
                    source: None,
                },
            ),
            Some(0) if matches!(out[0], Entry::Keep { from: 0, .. }) => {}
            Some(_) => {
                return Err(format!("`{}` must stay first", params.params[0].name));
            }
        }
    }
    Ok(out)
}

/// A list `(...)` with `items`, laid out like `old` (one per line when it
/// was, with its trailing comma).
fn relist(text: &str, old: (usize, usize), items: &[String]) -> String {
    let inner = &text[old.0 + 1..old.1 - 1];
    if !inner.contains('\n') || items.is_empty() {
        return format!("({})", items.join(", "));
    }
    let first = inner.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let indent = &first[..first.len() - first.trim_start().len()];
    let close_line = text[..old.1].rsplit('\n').next().unwrap_or("");
    let close = &close_line[..close_line.len() - close_line.trim_start().len()];
    let trailing = match inner.trim_end().ends_with(',') {
        true => ",",
        false => "",
    };
    format!(
        "(\n{indent}{}{trailing}\n{close})",
        items.join(&format!(",\n{indent}"))
    )
}

/// The new parameter list of a definition or declaration with `params`
/// (laid out by index like the definition the plan was made for).
fn new_params(text: &str, params: &Params, plan: &[Entry]) -> Option<String> {
    let items = plan
        .iter()
        .map(|e| match e {
            Entry::Keep { from, source } => source.clone().or_else(|| {
                params
                    .params
                    .get(*from)
                    .map(|p| text[p.span.0..p.span.1].to_owned())
            }),
            Entry::Add { source, .. } => Some(source.clone()),
        })
        .collect::<Option<Vec<String>>>()?;
    Some(relist(text, params.list, &items))
}

/// The new arguments of a call, or `None` when it cannot be done safely
/// (spread arguments, a value missing before one that is given).
fn new_args(
    text: &str,
    call: &CallSite,
    receiver: bool,
    params: usize,
    plan: &[Entry],
) -> Option<String> {
    if call.args.iter().any(|a| a.spread) {
        return None;
    }
    // `object.method(...)`: the object is the receiver, not an argument.
    let skip = usize::from(receiver && call.member);
    let source = |a: &skink_syntax::calls::Arg| text[a.span.0..a.span.1].to_owned();
    let positional: Vec<String> = call
        .args
        .iter()
        .filter(|a| a.keyword.is_none())
        .map(source)
        .collect();
    let mut items = Vec::new();
    let mut gap = false;
    for e in plan {
        let value = match e {
            Entry::Keep { from, .. } if *from < skip => continue,
            Entry::Keep { from, .. } => positional.get(from - skip).cloned(),
            Entry::Add { value, .. } => (!value.is_empty()).then(|| value.clone()),
        };
        match (value, gap) {
            (Some(_), true) => return None,
            (Some(v), false) => items.push(v),
            (None, _) => gap = true,
        }
    }
    if positional.len() + skip > params {
        // More arguments than parameters (variadic): not ours to reorder.
        return None;
    }
    items.extend(call.args.iter().filter(|a| a.keyword.is_some()).map(source));
    Some(relist(text, call.list, &items))
}

impl Workspace {
    pub(super) fn signature(
        &self,
        target: &str,
        spec: &str,
        dry_run: bool,
    ) -> Result<Outcome, String> {
        let s = self.resolve(target)?;
        let lang = self.lang(&s.path)?;
        let byte = text::offset(&s.text, s.line, s.col);
        let NameUse::Defines(def) = name_use(lang, &s.text, byte) else {
            return Err(format!(
                "{target}: not a function definition (name the function: PATH#name)"
            ));
        };
        let plan = plan(spec, &def)?;
        let receiver = def.params.first().is_some_and(|p| p.receiver);
        self.sync(&s.path, &s.text)?;
        let lsp = self.lsp(&s.path)?;
        let pos = Position::new(s.line, s.col);
        let mut uses = self.asking(|| {
            lsp.references(&s.path, pos, true)
                .map_err(|e| e.to_string())
        })?;
        let home = Location {
            path: s.path.clone(),
            range: Range {
                start: pos,
                end: pos,
            },
        };
        if !uses
            .iter()
            .any(|l| l.path == home.path && l.range.start == pos)
        {
            uses.push(home);
        }
        uses.sort_by(|a, b| (&a.path, a.range.start.line).cmp(&(&b.path, b.range.start.line)));
        // File -> (its text, the replacements in it)
        let mut edits: HashMap<PathBuf, (String, Vec<Splice>)> = HashMap::new();
        let (mut defs, mut calls, mut by_hand) = (0, 0, Vec::new());
        for u in &uses {
            let Some(l) = language_for_path(&u.path) else {
                continue;
            };
            let entry = match edits.entry(u.path.clone()) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert((self.text(&u.path)?, Vec::new()))
                }
            };
            let t = &entry.0;
            let b = text::offset(t, u.range.start.line, u.range.start.col);
            let at = format!(
                "{}:{}:{}  {}",
                self.show_path(&u.path),
                u.range.start.line + 1,
                u.range.start.col + 1,
                text::line(t, u.range.start.line).trim()
            );
            let change = match name_use(l, t, b) {
                NameUse::Defines(p) if p.params.len() == def.params.len() => {
                    defs += 1;
                    new_params(t, &p, &plan).map(|n| (p.list, n))
                }
                NameUse::Defines(_) => None,
                NameUse::Call(c) => {
                    calls += 1;
                    new_args(t, &c, receiver, def.params.len(), &plan).map(|n| (c.list, n))
                }
                NameUse::Imported => continue,
                NameUse::Other => {
                    by_hand.push(format!("{at}  (not a call)"));
                    continue;
                }
            };
            match change {
                Some(((a, z), n)) => entry.1.push((a, z, n)),
                None => by_hand.push(at),
            }
        }
        let mut changes: Vec<(PathBuf, String, String)> = edits
            .into_iter()
            .filter(|(_, (_, e))| !e.is_empty())
            .map(|(p, (t, e))| {
                let after = text::apply(&t, e);
                (p, t, after)
            })
            .collect();
        changes.sort_by(|a, b| a.0.cmp(&b.0));
        let mut o = self.write(changes, dry_run)?;
        let mut head = format!(
            "{} and {}",
            match defs {
                1 => "the definition".to_owned(),
                n => format!("{n} definitions and declarations"),
            },
            match calls {
                1 => "1 call".to_owned(),
                n => format!("{n} calls"),
            }
        );
        if !by_hand.is_empty() {
            head.push_str(&format!(
                "; {} to change by hand:\n{}",
                by_hand.len(),
                by_hand.join("\n")
            ));
        }
        o.text = format!("{head}\n{}", o.text);
        o.data["by_hand"] = json!(by_hand);
        Ok(o)
    }

    /// `move FROM TO`: a file when FROM names one, else a definition.
    pub(super) fn move_to(&self, from: &str, to: &str, dry_run: bool) -> Result<Outcome, String> {
        let src = self.path(from);
        match !from.contains('#') && src.is_file() {
            true => self.move_file(&src, &self.path(to), dry_run),
            false => self.move_definition(from, &self.path(to), dry_run),
        }
    }

    fn move_file(&self, src: &Path, to: &Path, dry_run: bool) -> Result<Outcome, String> {
        let dest = match to.is_dir() {
            true => to.join(src.file_name().ok_or("no file name")?),
            false => to.to_path_buf(),
        };
        if dest.exists() {
            return Err(format!("{} exists", self.show_path(&dest)));
        }
        let renames = [(src.to_path_buf(), dest.clone())];
        // What the servers would change: imports, module declarations.
        let edit = match self.lsp(src) {
            Ok(lsp) => {
                self.sync(src, &self.text(src)?)?;
                lsp.will_rename_files(&renames).map_err(|e| e.to_string())?
            }
            Err(_) => None,
        };
        let mut changes = Vec::new();
        for f in edit.iter().flat_map(|e| &e.files) {
            let before = self.text(&f.path)?;
            let after = text::apply_lsp(&before, &f.edits);
            // Edits to the moved file land in its new place.
            let path = match f.path == src {
                true => dest.clone(),
                false => f.path.clone(),
            };
            changes.push((path, before, after));
        }
        let moved = format!("{} -> {}", self.show_path(src), self.show_path(&dest));
        if dry_run {
            let mut o = self.write(changes, true)?;
            o.text = format!("would move {moved}\n{}", o.text);
            return Ok(o);
        }
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::rename(src, &dest).map_err(|e| format!("{moved}: {e}"))?;
        if let Some(lsp) = self.lsp.as_deref() {
            let _ = lsp.did_rename_files(&renames);
        }
        let updated = changes.len();
        let mut o = self.write(changes, false)?;
        let note = match (edit.is_some(), updated) {
            (false, _) => {
                "no language server updated imports; `refs` finds what still uses the old path"
            }
            (true, 0) => "nothing else needed changing",
            (true, _) => "imports updated by the language server",
        };
        o.text = format!("moved {moved}\n{note}\n{}", o.text);
        o.changed.extend([src.to_path_buf(), dest]);
        Ok(o)
    }

    fn move_definition(&self, target: &str, dest: &Path, dry_run: bool) -> Result<Outcome, String> {
        let s = self.resolve(target)?;
        let sym = s
            .symbol
            .as_ref()
            .ok_or_else(|| format!("{target}: not inside a definition"))?;
        if canonical(dest) == canonical(&s.path) {
            return Err("it is in that file already".into());
        }
        let (a, b) = sym.span;
        let mut code = s.text[a..b].to_owned();
        if !code.ends_with('\n') {
            code.push('\n');
        }
        // Files using it, before it moves (their imports may need fixing).
        // Its uses outside itself, before it moves.
        let uses: Vec<Location> = match self.lsp(&s.path) {
            Ok(lsp) => {
                self.sync(&s.path, &s.text)?;
                let pos = Position::new(s.line, s.col);
                self.asking(|| {
                    lsp.references(&s.path, pos, false)
                        .map_err(|e| e.to_string())
                })
                .unwrap_or_default()
                .into_iter()
                .filter(|l| {
                    l.path != s.path
                        || !(sym.first_line..=sym.last_line).contains(&l.range.start.line)
                })
                .collect()
            }
            Err(_) => Vec::new(),
        };
        let mut users: Vec<PathBuf> = uses.iter().map(|l| l.path.clone()).collect();
        users.sort();
        users.dedup();
        let left = {
            let t = text::apply(&s.text, vec![(a, b, String::new())]);
            // No run of blank lines where it was.
            let mut t = t
                .replace("\n\n\n\n", "\n\n")
                .replace("\n\n\n", "\n\n")
                .trim_end_matches('\n')
                .to_owned();
            if s.text.ends_with('\n') {
                t.push('\n');
            }
            t
        };
        let had = std::fs::read_to_string(dest).unwrap_or_default();
        let joined = match had.trim().is_empty() {
            true => code,
            false => format!("{}\n\n{code}", had.trim_end_matches('\n')),
        };
        let changes = vec![
            (s.path.clone(), s.text.clone(), left),
            (dest.to_path_buf(), had, joined),
        ];
        if dry_run {
            return self.write(changes, true);
        }
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let mut o = self.write(changes, false)?;
        let mut files = vec![s.path.clone(), dest.to_path_buf()];
        for u in users {
            if !files.contains(&u) {
                files.push(u);
            }
        }
        let stem = dest
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let fixed = self.fix_imports(&files, &stem);
        let lost = self.lost_uses(&uses, dest, &sym.name);
        let mut left: Vec<String> = files
            .iter()
            .zip(self.diagnostics_of(&files))
            .flat_map(|(p, ds)| {
                ds.into_iter()
                    .filter(|d| d.severity == Severity::Error)
                    .map(|d| self.diagnostic_line(p, &d))
                    .collect::<Vec<_>>()
            })
            .collect();
        left.extend(lost.iter().map(|(p, n)| {
            format!(
                "{}: {} no longer {} to it (import it, or make it public)",
                self.show_path(p),
                plural_uses(*n, &sym.name),
                if *n == 1 { "resolves" } else { "resolve" }
            )
        }));
        let mut text = format!(
            "moved `{}` to {}\n{}",
            sym.name,
            self.show_path(dest),
            o.text
        );
        if !fixed.is_empty() {
            text.push_str(&format!("fixed: {}\n", fixed.join("; ")));
        }
        match left.is_empty() {
            true if self.lsp.is_some() => text
                .push_str("the language servers report no errors, and every use still finds it\n"),
            true => text.push_str("no language server checked it\n"),
            false => text.push_str(&format!("left to fix:\n{}\n", left.join("\n"))),
        }
        o.text = text;
        o.data["fixed"] = json!(fixed);
        o.data["left"] = json!(left);
        o.changed.extend(files);
        Ok(o)
    }

    /// Files where fewer uses of the moved definition resolve than before
    /// (the servers' own count, so servers that report few errors are
    /// checked too), with how many are lost. Asked again for a few seconds
    /// while the servers catch up.
    fn lost_uses(&self, before: &[Location], dest: &Path, name: &str) -> Vec<(PathBuf, usize)> {
        let (Ok(lsp), Ok(t), Ok(lang)) = (self.lsp(dest), self.text(dest), self.lang(dest)) else {
            return Vec::new();
        };
        if before.is_empty() || self.sync(dest, &t).is_err() {
            return Vec::new();
        }
        let symbols = skink_syntax::outline(lang, &t);
        let Some(moved) = matching(&symbols, name).last().map(|s| (*s).clone()) else {
            return Vec::new();
        };
        let pos = Position::new(moved.name_line, moved.name_col);
        let count = |locs: &[Location]| {
            let mut m: HashMap<PathBuf, usize> = HashMap::new();
            for l in locs {
                *m.entry(canonical(&l.path)).or_default() += 1;
            }
            m
        };
        let was = count(before);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let now: Vec<Location> = lsp
                .references(dest, pos, false)
                .unwrap_or_default()
                .into_iter()
                .filter(|l| {
                    canonical(&l.path) != canonical(dest)
                        || !(moved.first_line..=moved.last_line).contains(&l.range.start.line)
                })
                .collect();
            let is = count(&now);
            let mut lost: Vec<(PathBuf, usize)> = was
                .iter()
                .filter_map(|(p, n)| {
                    // Its uses in the file it left now sit next to it.
                    let found = match *p == canonical(dest) {
                        true => *n,
                        false => is.get(p).copied().unwrap_or(0),
                    };
                    (found < *n).then(|| (p.clone(), n - found))
                })
                .collect();
            if lost.is_empty() || Instant::now() > deadline {
                lost.sort();
                return lost;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// Apply the servers' import quick fixes for the errors in `files`, one
    /// per file and round, until none is left to apply. Among several
    /// imports for one error, the one naming `prefer` (where the
    /// definition went), else the only one. Answers the titles applied.
    fn fix_imports(&self, files: &[PathBuf], prefer: &str) -> Vec<String> {
        let mut applied = Vec::new();
        for _round in 0..12 {
            let mut any = false;
            let diags = self.settle(files, &self.diagnostics_of(files), Duration::from_secs(3));
            for (p, ds) in files.iter().zip(diags) {
                let Ok(lsp) = self.lsp(p) else { continue };
                let Ok(t) = self.text(p) else { continue };
                if self.sync(p, &t).is_err() {
                    continue;
                }
                let fix = ds
                    .iter()
                    .filter(|d| d.severity == Severity::Error)
                    .find_map(|d| {
                        let actions = lsp.code_actions(p, d.range, std::slice::from_ref(d)).ok()?;
                        let imports: Vec<_> = actions
                            .into_iter()
                            .filter(|a| a.edit.is_some())
                            .filter(|a| {
                                let t = a.title.to_lowercase();
                                (t.contains("import") || t.contains("include"))
                                    && !t.contains("remove")
                                    && !t.contains("unused")
                            })
                            .collect();
                        let pick = imports
                            .iter()
                            .find(|a| !prefer.is_empty() && a.title.contains(prefer))
                            .or(match imports.as_slice() {
                                [one] => Some(one),
                                _ => None,
                            })?;
                        Some(pick.clone())
                    });
                let Some(fix) = fix else { continue };
                let Some(edit) = &fix.edit else { continue };
                if self.apply_workspace_edit(edit, false).is_ok() {
                    applied.push(fix.title.clone());
                    any = true;
                }
            }
            if !any {
                break;
            }
        }
        applied
    }
}

fn plural_uses(n: usize, name: &str) -> String {
    match n {
        1 => format!("1 use of `{name}`"),
        n => format!("{n} uses of `{name}`"),
    }
}

/// Replace bytes `.0..1` with `.2`.
type Splice = (usize, usize, String);
