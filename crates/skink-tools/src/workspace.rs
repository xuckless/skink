//! Running [`Op`]s: where file text comes from, how targets become
//! positions, and how edits are written and checked.

mod edits;
mod nav;
mod refactor;

use crate::{Op, text};
use serde_json::{Value, json};
use skink_lsp::{
    Diagnostic, FileOp, FormattingOptions, Location, LspProvider, Position, Range, ServerStatus,
    Severity, WorkspaceEdit,
};
use skink_syntax::{Lang, Symbol, language_for_path};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A file the editor has open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held {
    /// Same as on disk: edits go to disk and the editor reloads it.
    Saved(String),
    /// Edited in the editor and not saved: read from here, never written.
    Unsaved(String),
}

impl Held {
    fn text(&self) -> &str {
        match self {
            Held::Saved(t) | Held::Unsaved(t) => t,
        }
    }
}

/// How ready the language servers are.
#[derive(Debug, Clone, Copy)]
pub enum Warmth {
    /// The editor's servers, already indexed.
    Warm,
    /// Started for this run at `since`: early empty answers may only mean
    /// "still indexing", so they are asked again for a while.
    Cold { since: Instant },
}

/// What an op answers.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// For people and agents: compact, one fact per line.
    pub text: String,
    /// The same as data.
    pub data: Value,
    /// Files written.
    pub changed: Vec<PathBuf>,
}

impl Outcome {
    fn new(text: String, data: Value) -> Self {
        Outcome {
            text,
            data,
            changed: Vec::new(),
        }
    }
}

/// A project to run ops in.
pub struct Workspace {
    root: PathBuf,
    /// Relative paths in targets are taken from here.
    cwd: PathBuf,
    lsp: Option<Arc<dyn LspProvider>>,
    warmth: Warmth,
    /// Files open in the editor, by canonical path.
    held: HashMap<PathBuf, Held>,
    /// Files open in the language servers, with every workspace using them.
    docs: Arc<Mutex<HashMap<PathBuf, OpenDoc>>>,
    /// The ones this workspace uses.
    mine: Mutex<HashSet<PathBuf>>,
    life: DocLife,
    /// What cold servers report doing (their events are ours to read).
    indexing: Arc<Mutex<Indexing>>,
}

/// How long files stay open in the language servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DocLife {
    /// Until the process ends: the editor's servers, or one run's own.
    Process,
    /// While a run uses them: servers shared by many callers (`skink code`
    /// server), which must read every other file from disk, as it is now.
    Run,
}

/// A file open in the language servers.
struct OpenDoc {
    /// The path it was opened under.
    path: PathBuf,
    /// Workspaces using it.
    users: usize,
    /// The text the servers have.
    hash: u64,
}

/// Language servers shared by the workspaces of many runs, one per call
/// (`skink code --serve`): files open in them and what they are doing.
#[derive(Clone)]
pub struct Shared {
    docs: Arc<Mutex<HashMap<PathBuf, OpenDoc>>>,
    indexing: Arc<Mutex<Indexing>>,
    /// When the servers were started.
    pub(crate) since: Instant,
}

impl Shared {
    pub fn new() -> Self {
        Shared {
            docs: Arc::default(),
            indexing: Arc::default(),
            since: Instant::now(),
        }
    }
}

impl Default for Shared {
    fn default() -> Self {
        Self::new()
    }
}

fn hash_of(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// Work-done progress of servers this workspace started.
#[derive(Default)]
struct Indexing {
    /// Progress token -> title, while it runs.
    busy: HashMap<String, String>,
    /// Some server reported progress at all.
    seen: bool,
    /// When `busy` last became empty.
    idle_since: Option<Instant>,
    /// When a run last started a server: it is cold from then on, however
    /// long the workspace has been around (shared servers start on first
    /// use).
    started: Option<Instant>,
}

/// A position in a file, resolved from a target.
struct Spot {
    path: PathBuf,
    text: String,
    line: usize,
    col: usize,
    /// The definition named, or the innermost one around the line.
    symbol: Option<Symbol>,
    /// The word asked about (for messages).
    name: Option<String>,
}

const CANDIDATES_SHOWN: usize = 10;
/// After indexing: how long empty answers are asked again.
const COLD_RETRY: Duration = Duration::from_secs(10);
/// The longest wait for a server to finish indexing.
const INDEX_MAX: Duration = Duration::from_secs(180);
/// A server that reports no progress has this long to start.
const ANNOUNCE: Duration = Duration::from_secs(3);
/// Indexing is over once nothing ran for this long.
const SETTLED: Duration = Duration::from_secs(1);

/// `p` resolved; for a path not made yet (a move's destination), its
/// nearest existing folder resolved and the rest added, so it still
/// compares with resolved paths (macOS `/var` is `/private/var`, Windows
/// temp folders have short names).
fn canonical(p: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(p) {
        return c;
    }
    p.ancestors()
        .skip(1)
        .find_map(|a| {
            let c = std::fs::canonicalize(a).ok()?;
            Some(c.join(p.strip_prefix(a).ok()?))
        })
        .unwrap_or_else(|| p.to_path_buf())
}

/// A name without generics: `Foo<T>` is `Foo`.
fn bare(name: &str) -> &str {
    name.split(['<', '(', '[']).next().unwrap_or(name).trim()
}

fn severity(s: Severity) -> &'static str {
    match s {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
        Severity::Hint => "hint",
    }
}

impl Workspace {
    pub fn new(
        root: PathBuf,
        cwd: PathBuf,
        lsp: Option<Arc<dyn LspProvider>>,
        warmth: Warmth,
    ) -> Self {
        Workspace {
            root,
            cwd,
            lsp,
            warmth,
            held: HashMap::new(),
            docs: Arc::default(),
            mine: Mutex::default(),
            life: DocLife::Process,
            indexing: Arc::default(),
        }
    }

    /// Run on servers shared with other workspaces: files are open only
    /// while a workspace uses them.
    pub fn sharing(mut self, shared: &Shared) -> Self {
        self.docs = shared.docs.clone();
        self.indexing = shared.indexing.clone();
        self.warmth = Warmth::Cold {
            since: shared.since,
        };
        self.life = DocLife::Run;
        self
    }

    /// The editor's open files (any path; they are made canonical).
    pub fn with_held(mut self, held: impl IntoIterator<Item = (PathBuf, Held)>) -> Self {
        self.held = held.into_iter().map(|(p, h)| (canonical(&p), h)).collect();
        self
    }

    /// Use these language servers (the editor's, once it has them).
    pub fn with_lsp(mut self, lsp: Option<Arc<dyn LspProvider>>) -> Self {
        self.lsp = lsp;
        self
    }

    /// Where a target points: file, 0-based line and column.
    pub fn locate(&self, target: &str) -> Result<(PathBuf, usize, usize), String> {
        let s = self.resolve(target)?;
        Ok((s.path, s.line, s.col))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    // ---- paths and text ---------------------------------------------------------

    pub fn path(&self, s: &str) -> PathBuf {
        let p = Path::new(s);
        match p.is_absolute() {
            true => p.to_path_buf(),
            false => self.cwd.join(p),
        }
    }

    /// How a path is shown: from the working folder when inside it.
    pub fn show_path(&self, p: &Path) -> String {
        let p = canonical(p);
        let cwd = canonical(&self.cwd);
        let root = canonical(&self.root);
        p.strip_prefix(&cwd)
            .or_else(|_| p.strip_prefix(&root))
            .unwrap_or(&p)
            .display()
            .to_string()
            .replace('\\', "/")
    }

    fn held(&self, p: &Path) -> Option<&Held> {
        self.held.get(&canonical(p))
    }

    fn text(&self, p: &Path) -> Result<String, String> {
        if let Some(h) = self.held(p) {
            return Ok(h.text().to_owned());
        }
        std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", self.show_path(p)))
    }

    fn lang(&self, p: &Path) -> Result<Lang, String> {
        language_for_path(p).ok_or_else(|| {
            format!(
                "{}: no grammar for this file type (skink --search to find a package)",
                self.show_path(p)
            )
        })
    }

    /// Project files under `paths` (default: the project), `.gitignore`d
    /// ones left out.
    fn files(&self, paths: &[String]) -> Vec<PathBuf> {
        let roots: Vec<PathBuf> = match paths.is_empty() {
            true => vec![self.root.clone()],
            false => paths.iter().map(|p| self.path(p)).collect(),
        };
        let mut out = Vec::new();
        for r in roots {
            if r.is_file() {
                out.push(r);
                continue;
            }
            let walk = ignore::WalkBuilder::new(&r).hidden(true).build();
            out.extend(
                walk.flatten()
                    .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
                    .map(ignore::DirEntry::into_path),
            );
        }
        out.sort();
        out
    }

    // ---- language servers -------------------------------------------------------

    fn lsp(&self, p: &Path) -> Result<&dyn LspProvider, String> {
        let lsp = self
            .lsp
            .as_deref()
            .ok_or("no language servers in this mode")?;
        let file = self.show_path(p);
        match lsp.status(p) {
            ServerStatus::Ready(_) | ServerStatus::NotStarted => Ok(lsp),
            ServerStatus::NotInstalled(cmd) => Err(format!(
                "{file}: no language server: {cmd} is not installed (skink --install NAME adds one)"
            )),
            ServerStatus::Unsupported => {
                Err(format!("{file}: no language server for this file type"))
            }
            ServerStatus::Disabled => Err(format!("{file}: its language server is turned off")),
            ServerStatus::Failed(e) => Err(format!("{file}: the language server failed: {e}")),
        }
    }

    /// Make sure the server has the file as `text` (what is on disk now).
    /// The editor's files it knows.
    fn sync(&self, p: &Path, text: &str) -> Result<(), String> {
        let lsp = self.lsp(p)?;
        if self.held(p).is_some() {
            return Ok(());
        }
        if matches!(lsp.status(p), ServerStatus::NotStarted) {
            // Opening the file starts its server: wait for that one.
            let mut ix = self.indexing.lock().unwrap_or_else(|e| e.into_inner());
            ix.started = Some(Instant::now());
            ix.seen = false;
            ix.idle_since = None;
        }
        self.give(lsp, p, text).map_err(|e| e.to_string())
    }

    /// Open `p` in the servers as `text`, or send `text` if they have
    /// another; count this workspace as a user.
    fn give(&self, lsp: &dyn LspProvider, p: &Path, text: &str) -> skink_lsp::Result<()> {
        let key = canonical(p);
        let hash = hash_of(text);
        let mut docs = self.docs.lock().unwrap_or_else(|e| e.into_inner());
        match docs.get_mut(&key) {
            None => {
                lsp.did_open(p, text)?;
                docs.insert(
                    key.clone(),
                    OpenDoc {
                        path: p.to_path_buf(),
                        users: 0,
                        hash,
                    },
                );
            }
            Some(d) if d.hash != hash => {
                lsp.did_change(&d.path, text)?;
                d.hash = hash;
            }
            Some(_) => {}
        }
        let mut mine = self.mine.lock().unwrap_or_else(|e| e.into_inner());
        if let (true, Some(d)) = (mine.insert(key.clone()), docs.get_mut(&key)) {
            d.users += 1;
        }
        Ok(())
    }

    /// The server's copy after a write.
    fn resync(&self, p: &Path, text: &str) {
        let Some(lsp) = self.lsp.as_deref() else {
            return;
        };
        let _ = match self.held(p) {
            Some(_) => lsp.did_change(p, text),
            None => self.give(lsp, p, text),
        };
        let _ = lsp.did_save(p);
    }

    /// Cold servers: wait until they have finished indexing (their
    /// `$/progress` reports went quiet), or said nothing for a moment.
    /// Answers when they became ready (long ago for shared servers).
    fn wait_indexed(&self) -> Instant {
        let (Warmth::Cold { since }, Some(lsp)) = (self.warmth, self.lsp.as_deref()) else {
            return Instant::now();
        };
        let deadline = Instant::now() + INDEX_MAX;
        loop {
            let mut ix = self.indexing.lock().unwrap_or_else(|e| e.into_inner());
            let since = ix.started.map_or(since, |s| s.max(since));
            for ev in lsp.poll_events() {
                if let skink_lsp::LspEvent::Progress {
                    token, title, done, ..
                } = ev
                {
                    ix.seen = true;
                    match done {
                        true => {
                            ix.busy.remove(&token);
                        }
                        false => {
                            ix.busy.insert(token, title.unwrap_or_default());
                        }
                    }
                }
            }
            match ix.busy.is_empty() {
                true => {
                    ix.idle_since.get_or_insert_with(Instant::now);
                }
                false => ix.idle_since = None,
            }
            let quiet = ix.idle_since.is_some_and(|t| t.elapsed() >= SETTLED);
            let (done, ready) = match ix.seen {
                true => (quiet, ix.idle_since),
                false => (since.elapsed() >= ANNOUNCE, Some(since + ANNOUNCE)),
            };
            match (done, ready) {
                (true, Some(at)) => return at,
                _ if Instant::now() > deadline => return Instant::now(),
                _ => {}
            }
            drop(ix);
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Ask, and ask again for a while when cold servers answer nothing or
    /// "content modified" right after indexing.
    fn asking<T>(&self, mut ask: impl FnMut() -> Result<Vec<T>, String>) -> Result<Vec<T>, String> {
        let ready = self.wait_indexed();
        loop {
            let got = ask();
            let retry = match (&got, self.warmth) {
                (Ok(v), Warmth::Cold { .. }) => v.is_empty() && ready.elapsed() < COLD_RETRY,
                (Err(_), Warmth::Cold { .. }) => ready.elapsed() < COLD_RETRY,
                (_, Warmth::Warm) => false,
            };
            if !retry {
                return got;
            }
            std::thread::sleep(Duration::from_millis(400));
        }
    }

    fn diagnostics_of(&self, paths: &[PathBuf]) -> Vec<Vec<Diagnostic>> {
        paths
            .iter()
            .map(|p| {
                self.lsp
                    .as_deref()
                    .map(|l| l.diagnostics(p))
                    .unwrap_or_default()
            })
            .collect()
    }

    /// Diagnostics once the servers have settled: something changed and
    /// stayed so for a moment, or `wait` ran out.
    fn settle(
        &self,
        paths: &[PathBuf],
        before: &[Vec<Diagnostic>],
        wait: Duration,
    ) -> Vec<Vec<Diagnostic>> {
        let start = Instant::now();
        let mut last = before.to_vec();
        let mut changed_at: Option<Instant> = None;
        loop {
            let now = self.diagnostics_of(paths);
            if now != last {
                changed_at = Some(Instant::now());
                last = now;
            }
            let quiet = changed_at.map_or(start.elapsed(), |t| t.elapsed());
            let enough = match changed_at {
                Some(_) => quiet >= Duration::from_millis(600),
                None => start.elapsed() >= Duration::from_millis(1500).min(wait),
            };
            if enough || start.elapsed() >= wait {
                return last;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    // ---- targets ----------------------------------------------------------------

    /// `PATH#Name`, `PATH:LINE#name`, `PATH:LINE:COL`, `#Name`.
    fn resolve(&self, target: &str) -> Result<Spot, String> {
        let (loc, name) = match target.rsplit_once('#') {
            Some((l, n)) if !n.is_empty() => (l, Some(n.trim().to_owned())),
            _ => (target, None),
        };
        if loc.is_empty() {
            let name = name.ok_or("empty target")?;
            return self.resolve_anywhere(&name);
        }
        let l = skink_core::parse_location(loc, |p| self.path(&p.display().to_string()).exists());
        let path = self.path(&l.path.display().to_string());
        let text = self.text(&path)?;
        let symbols = language_for_path(&path)
            .map(|lang| skink_syntax::outline(lang, &text))
            .unwrap_or_default();
        let around = |line: usize| {
            symbols
                .iter()
                .filter(|s| s.first_line <= line && line <= s.last_line)
                .max_by_key(|s| s.depth)
                .cloned()
        };
        match (l.line, l.col, name) {
            (Some(line), Some(col), name) => {
                let (line, col) = (line.saturating_sub(1), col.saturating_sub(1));
                Ok(Spot {
                    symbol: around(line),
                    path,
                    text,
                    line,
                    col,
                    name,
                })
            }
            (Some(line), None, Some(name)) => {
                let line = line.saturating_sub(1);
                let word = bare(name.rsplit("::").next().unwrap_or(&name)).to_owned();
                // The line given, else the nearest one with the word.
                let near = (0..=10usize).flat_map(|d| [line + d, line.wrapping_sub(d)]);
                let (line, col) = near
                    .filter(|&l| l < text.lines().count())
                    .find_map(|l| text::word_col(text::line(&text, l), &word).map(|c| (l, c)))
                    .ok_or_else(|| format!("`{word}` is not on or near line {}", line + 1))?;
                Ok(Spot {
                    symbol: around(line),
                    path,
                    text,
                    line,
                    col,
                    name: Some(word),
                })
            }
            (Some(line), None, None) => {
                let line = line.saturating_sub(1);
                let lt = text::line(&text, line);
                let col = lt
                    .chars()
                    .position(|c| c.is_alphanumeric() || c == '_')
                    .unwrap_or(0);
                Ok(Spot {
                    symbol: around(line),
                    path,
                    text,
                    line,
                    col,
                    name: None,
                })
            }
            (None, _, Some(name)) => {
                let s = self.pick(&path, &symbols, &name)?;
                Ok(Spot {
                    line: s.name_line,
                    col: s.name_col,
                    path,
                    text,
                    name: Some(s.name.clone()),
                    symbol: Some(s),
                })
            }
            (None, _, None) => Err(format!(
                "{target}: say which symbol: {loc}#Name, {loc}:LINE#name or {loc}:LINE:COL"
            )),
        }
    }

    /// The definition `name` (`Type::method` narrows by parents) in a file.
    fn pick(&self, path: &Path, symbols: &[Symbol], name: &str) -> Result<Symbol, String> {
        let hits = matching(symbols, name);
        // Several, one outside test code: that one (`Hover`, not
        // `tests::Hover`).
        let real: Vec<&Symbol> = hits
            .iter()
            .copied()
            .filter(|s| !in_tests(symbols, s))
            .collect();
        let hits = match real.len() {
            1 => real,
            _ => hits,
        };
        match hits.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(format!(
                "{}: no definition named `{name}` (outline lists them)",
                self.show_path(path)
            )),
            many => Err(format!(
                "{} definitions match `{name}`; name the parent or the line:\n{}",
                many.len(),
                many.iter()
                    .take(CANDIDATES_SHOWN)
                    .map(|s| format!(
                        "  {}:{}#{}  {} {}",
                        self.show_path(path),
                        s.name_line + 1,
                        s.name,
                        s.kind,
                        qualified(symbols, s)
                    ))
                    .collect::<Vec<_>>()
                    .join("\n")
            )),
        }
    }

    fn resolve_anywhere(&self, name: &str) -> Result<Spot, String> {
        let found = self.find_defs(name, None, CANDIDATES_SHOWN + 1);
        match found.as_slice() {
            [(path, s, _)] => {
                let text = self.text(path)?;
                Ok(Spot {
                    line: s.name_line,
                    col: s.name_col,
                    path: path.clone(),
                    text,
                    name: Some(s.name.clone()),
                    symbol: Some(s.clone()),
                })
            }
            [] => Err(format!("no definition named `{name}` in the project")),
            many => Err(format!(
                "{} definitions match `{name}`; add the file (PATH#{name}):\n{}",
                many.len(),
                many.iter()
                    .take(CANDIDATES_SHOWN)
                    .map(|(p, s, q)| format!(
                        "  {}:{}  {} {q}",
                        self.show_path(p),
                        s.name_line + 1,
                        s.kind
                    ))
                    .collect::<Vec<_>>()
                    .join("\n")
            )),
        }
    }

    /// Definitions named `name` across the project: (file, symbol, its
    /// qualified name).
    fn find_defs(
        &self,
        name: &str,
        kind: Option<&str>,
        limit: usize,
    ) -> Vec<(PathBuf, Symbol, String)> {
        let word = bare(name.rsplit("::").next().unwrap_or(name)).to_owned();
        let mut out = Vec::new();
        for path in self.files(&[]) {
            let Some(lang) = language_for_path(&path) else {
                continue;
            };
            let Ok(text) = self.text(&path) else { continue };
            if !text.contains(&word) {
                continue;
            }
            let symbols = skink_syntax::outline(lang, &text);
            for s in matching(&symbols, name) {
                if kind.is_some_and(|k| k != s.kind) {
                    continue;
                }
                out.push((path.clone(), s.clone(), qualified(&symbols, s)));
                if out.len() >= limit {
                    return out;
                }
            }
        }
        out
    }

    // ---- ops --------------------------------------------------------------------

    pub fn run(&self, op: &Op) -> Result<Outcome, String> {
        match op {
            Op::Map {
                paths,
                depth,
                limit,
            } => self.map(paths, depth.unwrap_or(2), *limit),
            Op::Outline { path } => self.outline(&self.path(path)),
            Op::Show { target, also } => {
                let all: Vec<&str> = std::iter::once(target.as_str())
                    .chain(also.iter().map(String::as_str))
                    .collect();
                self.show_all(&all)
            }
            Op::Callers { target, limit } => {
                self.calls(target, skink_lsp::CallWay::Incoming, limit.unwrap_or(100))
            }
            Op::Calls { target, limit } => {
                self.calls(target, skink_lsp::CallWay::Outgoing, limit.unwrap_or(100))
            }
            Op::Impls { target, limit } => self.impls(target, limit.unwrap_or(100)),
            Op::Insert {
                target,
                text,
                at,
                dry_run,
            } => self.insert(target, text, *at, *dry_run),
            Op::Signature {
                target,
                params,
                dry_run,
            } => self.signature(target, params, *dry_run),
            Op::Move { from, to, dry_run } => self.move_to(from, to, *dry_run),
            Op::Find { name, kind, limit } => self.find(name, kind.as_deref(), limit.unwrap_or(50)),
            Op::Def { target } => {
                let s = self.resolve(target)?;
                self.sync(&s.path, &s.text)?;
                let lsp = self.lsp(&s.path)?;
                let pos = Position::new(s.line, s.col);
                let locs =
                    self.asking(|| lsp.definition(&s.path, pos).map_err(|e| e.to_string()))?;
                self.locations(
                    &locs,
                    ("definition", "definitions"),
                    &format!("of `{}`", s.name_or(&s.text)),
                    50,
                )
            }
            Op::Refs { target, limit } => {
                let s = self.resolve(target)?;
                self.sync(&s.path, &s.text)?;
                let lsp = self.lsp(&s.path)?;
                let pos = Position::new(s.line, s.col);
                let locs = self.asking(|| {
                    lsp.references(&s.path, pos, true)
                        .map_err(|e| e.to_string())
                })?;
                self.locations(
                    &locs,
                    ("reference", "references"),
                    &format!("to `{}`", s.name_or(&s.text)),
                    limit.unwrap_or(200),
                )
            }
            Op::Hover { target } => {
                let s = self.resolve(target)?;
                self.sync(&s.path, &s.text)?;
                let lsp = self.lsp(&s.path)?;
                let pos = Position::new(s.line, s.col);
                let h = self.asking(|| {
                    lsp.hover(&s.path, pos)
                        .map(|h| h.into_iter().collect())
                        .map_err(|e| e.to_string())
                })?;
                let text = h
                    .first()
                    .map_or_else(|| "nothing known here".to_owned(), |h| h.text.clone());
                Ok(Outcome::new(text.clone(), json!({ "hover": text })))
            }
            Op::Diagnostics { paths, wait } => self.diagnostics(paths, *wait),
            Op::Rename {
                target,
                to,
                dry_run,
            } => {
                let s = self.resolve(target)?;
                self.sync(&s.path, &s.text)?;
                let lsp = self.lsp(&s.path)?;
                let pos = Position::new(s.line, s.col);
                let edit = self
                    .asking(|| {
                        lsp.rename(&s.path, pos, to)
                            .map(|e| e.into_iter().collect())
                            .map_err(|e| e.to_string())
                    })?
                    .pop()
                    .ok_or_else(|| {
                        format!(
                            "the language server cannot rename `{}` here",
                            s.name_or(&s.text)
                        )
                    })?;
                self.apply_workspace_edit(&edit, *dry_run)
            }
            Op::Replace {
                target,
                text,
                dry_run,
            } => {
                let s = self.resolve(target)?;
                let sym = s
                    .symbol
                    .as_ref()
                    .ok_or_else(|| format!("{target}: not inside a definition"))?;
                let (a, b) = sym.span;
                let mut new = text.clone();
                if s.text[..b].ends_with('\n') && !new.ends_with('\n') {
                    new.push('\n');
                }
                let after = text::apply(&s.text, vec![(a, b, new)]);
                self.write(vec![(s.path.clone(), s.text.clone(), after)], *dry_run)
            }
            Op::Edit {
                path,
                old,
                new,
                all,
                dry_run,
            } => self.edit(path, old, new, *all, *dry_run),
            Op::Search {
                pattern,
                paths,
                lang,
                limit,
            } => self.search(pattern, paths, lang.as_deref(), limit.unwrap_or(200)),
            Op::Rewrite {
                pattern,
                to,
                paths,
                lang,
                dry_run,
            } => self.rewrite(pattern, to, paths, lang.as_deref(), *dry_run),
            Op::Format { path, dry_run } => {
                let path = self.path(path);
                let text = self.text(&path)?;
                self.sync(&path, &text)?;
                let lsp = self.lsp(&path)?;
                let edits = lsp
                    .formatting(&path, FormattingOptions::default())
                    .map_err(|e| e.to_string())?;
                let after = text::apply_lsp(&text, &edits);
                self.write(vec![(path, text, after)], *dry_run)
            }
        }
    }

    fn outline(&self, path: &Path) -> Result<Outcome, String> {
        if path.is_dir() {
            let p = self.show_path(path);
            return Err(format!(
                "{p} is a folder: `skink code map {p}` outlines every file in it, one line each"
            ));
        }
        let text = self.text(path)?;
        let lang = self.lang(path)?;
        let symbols = skink_syntax::outline(lang, &text);
        let mut out = format!(
            "{} ({}, {} lines)\n",
            self.show_path(path),
            lang.name(),
            text.lines().count()
        );
        let width = text.lines().count().to_string().len() * 2 + 1;
        for s in &symbols {
            let lines = format!("{}-{}", s.first_line + 1, s.last_line + 1);
            out.push_str(&format!(
                "{lines:<width$}  {}{} {}\n",
                "  ".repeat(s.depth),
                s.kind,
                s.name
            ));
        }
        if symbols.is_empty() {
            out.push_str("(no definitions)\n");
        }
        let data: Vec<Value> = symbols
            .iter()
            .map(|s| {
                json!({"kind": s.kind, "name": s.name, "depth": s.depth,
                       "first_line": s.first_line + 1, "last_line": s.last_line + 1})
            })
            .collect();
        Ok(Outcome::new(out, json!({ "symbols": data })))
    }

    fn show(&self, target: &str) -> Result<Outcome, String> {
        let s = self.resolve(target)?;
        let sym = s
            .symbol
            .as_ref()
            .ok_or_else(|| format!("{target}: not inside a definition"))?;
        let (a, b) = sym.span;
        let first = s.text[..a].matches('\n').count();
        let body = &s.text[a..b];
        let mut out = format!(
            "{}:{}-{}  {} {}\n",
            self.show_path(&s.path),
            first + 1,
            first + body.lines().count(),
            sym.kind,
            sym.name
        );
        for (i, l) in body.lines().enumerate() {
            out.push_str(&format!("{:>5}  {l}\n", first + i + 1));
        }
        Ok(Outcome::new(
            out,
            json!({"path": self.show_path(&s.path), "first_line": first + 1, "source": body}),
        ))
    }

    fn find(&self, name: &str, kind: Option<&str>, limit: usize) -> Result<Outcome, String> {
        let found = self.find_defs(name, kind, limit);
        let mut out = String::new();
        for (p, s, q) in &found {
            out.push_str(&format!(
                "{}:{}  {} {q}\n",
                self.show_path(p),
                s.name_line + 1,
                s.kind
            ));
        }
        if found.is_empty() {
            out = format!("no definition named `{name}`\n");
        }
        let data: Vec<Value> = found
            .iter()
            .map(|(p, s, q)| json!({"path": self.show_path(p), "line": s.name_line + 1, "kind": s.kind, "name": q}))
            .collect();
        Ok(Outcome::new(out, json!({ "definitions": data })))
    }

    fn diagnostics(&self, paths: &[String], wait: Option<f64>) -> Result<Outcome, String> {
        let files: Vec<PathBuf> = match paths.is_empty() {
            true => self.held.keys().cloned().collect(),
            false => paths.iter().map(|p| self.path(p)).collect(),
        };
        if files.is_empty() {
            return Err("name the files to check".into());
        }
        let mut skipped = Vec::new();
        let mut checked = Vec::new();
        for f in files {
            match self.text(&f).and_then(|t| self.sync(&f, &t)) {
                Ok(()) => checked.push(f),
                Err(e) => skipped.push(e),
            }
        }
        let wait = Duration::from_secs_f64(wait.unwrap_or(3.0).clamp(0.0, 120.0));
        self.wait_indexed();
        let before = vec![Vec::new(); checked.len()];
        let now = self.settle(&checked, &before, wait);
        let mut out = String::new();
        let mut data = Vec::new();
        let (mut errors, mut warnings) = (0, 0);
        for (p, ds) in checked.iter().zip(&now) {
            for d in ds {
                match d.severity {
                    Severity::Error => errors += 1,
                    Severity::Warning => warnings += 1,
                    _ => {}
                }
                let line = self.diagnostic_line(p, d);
                out.push_str(&line);
                out.push('\n');
                data.push(json!({"path": self.show_path(p), "line": d.range.start.line + 1,
                    "col": d.range.start.col + 1, "severity": severity(d.severity), "message": d.message,
                    "source": d.source, "code": d.code}));
            }
        }
        out.push_str(&format!(
            "{errors} errors, {warnings} warnings in {} files\n",
            checked.len()
        ));
        for s in &skipped {
            out.push_str(&format!("not checked: {s}\n"));
        }
        Ok(Outcome::new(
            out,
            json!({ "diagnostics": data, "not_checked": skipped }),
        ))
    }

    fn diagnostic_line(&self, p: &Path, d: &Diagnostic) -> String {
        let src = match (&d.source, &d.code) {
            (Some(s), Some(c)) => format!(" [{s} {c}]"),
            (Some(s), None) => format!(" [{s}]"),
            (None, Some(c)) => format!(" [{c}]"),
            (None, None) => String::new(),
        };
        let msg = d.message.lines().next().unwrap_or_default();
        format!(
            "{}:{}:{} {}: {msg}{src}",
            self.show_path(p),
            d.range.start.line + 1,
            d.range.start.col + 1,
            severity(d.severity)
        )
    }

    fn search(
        &self,
        pattern: &str,
        paths: &[String],
        lang: Option<&str>,
        limit: usize,
    ) -> Result<Outcome, String> {
        let want = lang
            .map(|l| Lang::from_name(l).ok_or_else(|| format!("unknown language {l}")))
            .transpose()?;
        let mut out = String::new();
        let mut data = Vec::new();
        let mut first_error = None;
        let mut total = 0;
        for path in self.files(paths) {
            let Some(l) = language_for_path(&path) else {
                continue;
            };
            if want.is_some_and(|w| w != l) {
                continue;
            }
            let Ok(text) = self.text(&path) else { continue };
            match skink_syntax::structural_find(l, &text, pattern) {
                Ok(ms) => {
                    for m in ms {
                        total += 1;
                        if total > limit {
                            continue;
                        }
                        let at = format!("{}:{}:{}", self.show_path(&path), m.line + 1, m.col + 1);
                        let line = text::line(&text, m.line).trim();
                        out.push_str(&format!("{at}  {line}\n"));
                        data.push(json!({"at": at, "match": &text[m.start..m.end]}));
                    }
                }
                Err(e) => {
                    first_error.get_or_insert(format!("{}: {e}", l.name()));
                }
            }
        }
        if total == 0
            && let Some(e) = first_error
        {
            return Err(e);
        }
        if total > limit {
            out.push_str(&format!("... {} more (raise --limit)\n", total - limit));
        }
        out.insert_str(0, &format!("{total} matches\n"));
        Ok(Outcome::new(
            out,
            json!({ "matches": data, "total": total }),
        ))
    }

    fn rewrite(
        &self,
        pattern: &str,
        to: &str,
        paths: &[String],
        lang: Option<&str>,
        dry_run: bool,
    ) -> Result<Outcome, String> {
        let want = lang
            .map(|l| Lang::from_name(l).ok_or_else(|| format!("unknown language {l}")))
            .transpose()?;
        let mut changes = Vec::new();
        let mut first_error = None;
        for path in self.files(paths) {
            let Some(l) = language_for_path(&path) else {
                continue;
            };
            if want.is_some_and(|w| w != l) {
                continue;
            }
            let Ok(text) = self.text(&path) else { continue };
            match skink_syntax::structural_replace(l, &text, pattern, to) {
                Ok(Some(new)) => changes.push((path, text, new)),
                Ok(None) => {}
                Err(e) => {
                    first_error.get_or_insert(format!("{}: {e}", l.name()));
                }
            }
        }
        if changes.is_empty()
            && let Some(e) = first_error
        {
            return Err(e);
        }
        self.write(changes, dry_run)
    }

    fn apply_workspace_edit(&self, e: &WorkspaceEdit, dry_run: bool) -> Result<Outcome, String> {
        if e.ops.iter().any(|o| matches!(o, FileOp::Delete { .. })) {
            return Err(
                "the server wants to delete files; do that in Skink (refactor preview)".into(),
            );
        }
        let mut notes = Vec::new();
        if !dry_run {
            for op in &e.ops {
                match op {
                    FileOp::Create { path } if !path.exists() => {
                        std::fs::write(path, "").map_err(|err| err.to_string())?;
                        notes.push(format!("created {}", self.show_path(path)));
                    }
                    FileOp::Rename { from, to } => {
                        if self
                            .held(from)
                            .is_some_and(|h| matches!(h, Held::Unsaved(_)))
                        {
                            return Err(format!(
                                "{} has unsaved edits in Skink",
                                self.show_path(from)
                            ));
                        }
                        std::fs::rename(from, to).map_err(|err| err.to_string())?;
                        notes.push(format!(
                            "moved {} to {}",
                            self.show_path(from),
                            self.show_path(to)
                        ));
                    }
                    FileOp::Create { .. } | FileOp::Delete { .. } => {}
                }
            }
        } else {
            notes.extend(e.ops.iter().map(|o| format!("would {o:?}")));
        }
        let mut changes = Vec::new();
        for f in e.files.iter().filter(|f| !f.edits.is_empty()) {
            let before = self.text(&f.path)?;
            let after = text::apply_lsp(&before, &f.edits);
            changes.push((f.path.clone(), before, after));
        }
        let mut o = self.write(changes, dry_run)?;
        for n in notes.iter().rev() {
            o.text.insert_str(0, &format!("{n}\n"));
        }
        Ok(o)
    }

    /// Write new texts (or show them as a diff), then report the problems
    /// that appeared and went away.
    fn write(
        &self,
        changes: Vec<(PathBuf, String, String)>,
        dry_run: bool,
    ) -> Result<Outcome, String> {
        let changes: Vec<_> = changes.into_iter().filter(|(_, a, b)| a != b).collect();
        if changes.is_empty() {
            return Ok(Outcome::new(
                "nothing to change\n".into(),
                json!({ "files": [] }),
            ));
        }
        let unsaved: Vec<String> = changes
            .iter()
            .filter(|(p, _, _)| matches!(self.held(p), Some(Held::Unsaved(_))))
            .map(|(p, _, _)| self.show_path(p))
            .collect();
        if !unsaved.is_empty() && !dry_run {
            return Err(format!(
                "unsaved edits in Skink; save or undo them first: {}",
                unsaved.join(", ")
            ));
        }
        let names: Vec<String> = changes.iter().map(|(p, _, _)| self.show_path(p)).collect();
        if dry_run {
            let diff: String = changes
                .iter()
                .map(|(p, a, b)| text::unified(&self.show_path(p), a, b))
                .collect();
            return Ok(Outcome::new(
                diff.clone(),
                json!({ "files": names, "diff": diff }),
            ));
        }
        let paths: Vec<PathBuf> = changes.iter().map(|(p, _, _)| p.clone()).collect();
        let checked: Vec<PathBuf> = paths
            .iter()
            .filter(|p| self.lsp(p).is_ok())
            .cloned()
            .collect();
        for (p, a, _) in &changes {
            if checked.contains(p) {
                let _ = self.sync(p, a);
            }
        }
        if !checked.is_empty() {
            // What the problems were before, once servers have looked.
            self.wait_indexed();
            let _ = self.settle(
                &checked,
                &self.diagnostics_of(&checked),
                Duration::from_secs(2),
            );
        }
        let before = self.diagnostics_of(&checked);
        for (p, _, b) in &changes {
            std::fs::write(p, b).map_err(|e| format!("{}: {e}", self.show_path(p)))?;
        }
        for (p, _, b) in &changes {
            if checked.contains(p) {
                self.resync(p, b);
            }
        }
        let files = match names.len() {
            1 => "1 file".to_owned(),
            n => format!("{n} files"),
        };
        let mut out = format!("changed {files}: {}\n", names.join(", "));
        let mut new_problems = Vec::new();
        if !checked.is_empty() {
            let after = self.settle(&checked, &before, Duration::from_secs(4));
            let (mut fixed, mut added) = (0, 0);
            for ((p, b), a) in checked.iter().zip(&before).zip(&after) {
                let key = |d: &Diagnostic| (d.severity, d.message.clone(), d.code.clone());
                let mut old: Vec<_> = b.iter().map(key).collect();
                for d in a {
                    match old.iter().position(|k| *k == key(d)) {
                        Some(i) => {
                            old.swap_remove(i);
                        }
                        None if matches!(d.severity, Severity::Error | Severity::Warning) => {
                            added += 1;
                            new_problems.push(self.diagnostic_line(p, d));
                        }
                        None => {}
                    }
                }
                fixed += old
                    .iter()
                    .filter(|k| matches!(k.0, Severity::Error | Severity::Warning))
                    .count();
            }
            match added {
                0 => out.push_str("no new problems"),
                1 => out.push_str(&format!("1 new problem:\n{}", new_problems.join("\n"))),
                n => out.push_str(&format!("{n} new problems:\n{}", new_problems.join("\n"))),
            }
            if fixed > 0 {
                out.push_str(&format!(" ({fixed} fixed)"));
            }
            out.push('\n');
        }
        // Say so when nothing checked a file, so silence never reads as
        // "no problems".
        let unchecked: Vec<&PathBuf> = paths.iter().filter(|p| !checked.contains(p)).collect();
        if let Some(first) = unchecked.first() {
            let why = self.lsp(first).err().unwrap_or_default();
            let why = why.rsplit(": ").next().unwrap_or(&why);
            out.push_str(&format!(
                "not checked by a language server: {} ({why})\n",
                unchecked
                    .iter()
                    .map(|p| self.show_path(p))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        Ok(Outcome {
            text: out,
            data: json!({ "files": names, "new_problems": new_problems,
                "unchecked": unchecked.iter().map(|p| self.show_path(p)).collect::<Vec<_>>() }),
            changed: paths,
        })
    }
}

impl Spot {
    fn name_or(&self, text: &str) -> String {
        self.name.clone().unwrap_or_else(|| {
            let l = text::line(text, self.line);
            l.chars()
                .skip(self.col)
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect()
        })
    }
}

/// Symbols called `name`; `A::b` (or `A.b`) also needs a parent called `A`.
fn matching<'s>(symbols: &'s [Symbol], name: &str) -> Vec<&'s Symbol> {
    let parts = parts_of(name);
    let Some((last, parents)) = parts.split_last() else {
        return Vec::new();
    };
    symbols
        .iter()
        .enumerate()
        .filter(|(i, s)| {
            // A definition's name may carry its owners too (C++
            // `Type::method` written outside the class).
            let own = parts_of(&s.name);
            let Some((name, owners)) = own.split_last() else {
                return false;
            };
            if name != last {
                return false;
            }
            let chain = ancestors(symbols, *i);
            let mut path = chain
                .iter()
                .flat_map(|a| parts_of(&a.name))
                .chain(owners.iter().copied());
            // Parents in order, not necessarily adjacent.
            parents.iter().all(|p| path.any(|a| a == *p))
        })
        .map(|(_, s)| s)
        .collect()
}

/// `a::B.c` as `[a, B, c]`, each part bare.
fn parts_of(name: &str) -> Vec<&str> {
    name.split("::")
        .flat_map(|p| p.split('.'))
        .map(bare)
        .filter(|p| !p.is_empty())
        .collect()
}

/// Inside a `mod tests` (or `test`).
fn in_tests(symbols: &[Symbol], s: &Symbol) -> bool {
    let Some(i) = symbols.iter().position(|x| std::ptr::eq(x, s)) else {
        return false;
    };
    ancestors(symbols, i)
        .iter()
        .any(|a| a.kind == "mod" && matches!(a.name.as_str(), "tests" | "test"))
}

/// The definitions around `symbols[i]`, outermost first.
fn ancestors(symbols: &[Symbol], i: usize) -> Vec<&Symbol> {
    let s = &symbols[i];
    let mut out: Vec<&Symbol> = symbols[..i]
        .iter()
        .filter(|p| p.depth < s.depth && p.first_line <= s.first_line && s.last_line <= p.last_line)
        .collect();
    out.sort_by_key(|p| p.depth);
    out
}

fn qualified(symbols: &[Symbol], s: &Symbol) -> String {
    let i = symbols.iter().position(|x| x == s).unwrap_or(0);
    let mut parts: Vec<&str> = ancestors(symbols, i)
        .iter()
        .map(|a| bare(&a.name))
        .collect();
    parts.push(&s.name);
    parts.join("::")
}

impl Drop for Workspace {
    /// Shared servers: close the files no other workspace uses, so the
    /// servers read them from disk again.
    fn drop(&mut self) {
        let (DocLife::Run, Some(lsp)) = (self.life, self.lsp.as_deref()) else {
            return;
        };
        let mine = std::mem::take(self.mine.get_mut().unwrap_or_else(|e| e.into_inner()));
        let mut docs = self.docs.lock().unwrap_or_else(|e| e.into_inner());
        for key in mine {
            let Some(d) = docs.get_mut(&key) else {
                continue;
            };
            d.users = d.users.saturating_sub(1);
            if d.users == 0
                && let Some(d) = docs.remove(&key)
            {
                let _ = lsp.did_close(&d.path);
            }
        }
    }
}
