//! Project-wide search: ripgrep's crates (`ignore`, `grep-regex`,
//! `grep-searcher`, MIT/Unlicense) walk the project on a worker thread and
//! stream matches into a results tab; replace goes through the refactor
//! preview. Structural search (`:sgrep` / `:srep`) walks the same way but
//! matches with ast-grep patterns (see `skink_syntax::structural_find`).

use crate::doc::Jump;
use crate::refactor::{FilePatch, Preview, Source};
use crate::{App, prompt::PromptKind};
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{BinaryDetection, SearcherBuilder, sinks::UTF8};
use skink_core::SearchOptions;
use skink_syntax::{Lang, language_for_path, structural_find, structural_replace};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

/// Stop after this many matches (the results tab stays usable).
const MAX_HITS: usize = 5_000;
/// Matches per file shown (the count still says how many there are).
const MAX_PER_FILE: usize = 200;
/// Longest preview of a matching line.
const PREVIEW_CHARS: usize = 160;
/// How often streamed results redraw the tab.
const REFRESH: Duration = Duration::from_millis(120);

#[derive(Debug, Clone)]
pub struct Hit {
    /// 0-based line and char column of the first match on the line.
    pub line: usize,
    pub col: usize,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct FileHits {
    pub path: PathBuf,
    pub hits: Vec<Hit>,
}

#[derive(Debug)]
pub enum Msg {
    File(FileHits),
    Finished { capped: bool },
    Failed(String),
}

/// How a query matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// ripgrep regex / literal with the find-bar toggles.
    Text,
    /// An ast-grep pattern, run on files of this language family.
    Structural(Lang),
}

/// What was searched for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    pub opts: SearchOptions,
    pub mode: Mode,
    /// The first is the main root; paths show relative to their root.
    pub roots: Vec<PathBuf>,
}

impl Query {
    pub fn title(&self) -> String {
        match self.mode {
            Mode::Text => format!("Search: {}", self.text),
            Mode::Structural(l) => format!("Structural search ({}): {}", l.name(), self.text),
        }
    }
}

/// The project search lifecycle.
#[allow(clippy::large_enum_variant)]
pub enum SearchJob {
    Idle,
    Running {
        query: Query,
        rx: mpsc::Receiver<Msg>,
        /// Dropping it stops the worker.
        _cancel: Cancel,
        found: Vec<FileHits>,
        drawn: Instant,
    },
    Done {
        query: Query,
        found: Vec<FileHits>,
    },
}

/// Stops the worker when the running job is dropped or replaced.
pub struct Cancel(Arc<AtomicBool>);

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Walk `root` and send matches. Runs on its own thread.
fn search(
    roots: &[PathBuf],
    pattern: &str,
    insensitive: bool,
    cancel: &AtomicBool,
    tx: &mpsc::Sender<Msg>,
    wake: &dyn Fn(),
) {
    let matcher = match RegexMatcherBuilder::new()
        .case_insensitive(insensitive)
        .build(pattern)
    {
        Ok(m) => m,
        Err(e) => {
            let _ = tx.send(Msg::Failed(format!("bad pattern: {e}")));
            return wake();
        }
    };
    let mut searcher = SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(0))
        .line_number(true)
        .build();
    let mut total = 0;
    let mut woke = Instant::now();
    let Some((first, rest)) = roots.split_first() else {
        return;
    };
    let mut walk = ignore::WalkBuilder::new(first);
    for r in rest {
        walk.add(r);
    }
    for entry in walk.build().flatten() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let mut hits = Vec::new();
        let _ = searcher.search_path(
            &matcher,
            entry.path(),
            UTF8(|lnum, line| {
                use grep_matcher::Matcher;
                let col = matcher
                    .find(line.as_bytes())
                    .ok()
                    .flatten()
                    .map_or(0, |m| line[..m.start()].chars().count());
                let text: String = line
                    .trim_end_matches(['\n', '\r'])
                    .chars()
                    .take(PREVIEW_CHARS)
                    .collect();
                hits.push(Hit {
                    line: lnum.saturating_sub(1) as usize,
                    col,
                    text,
                });
                Ok(hits.len() < MAX_PER_FILE)
            }),
        );
        if hits.is_empty() {
            continue;
        }
        total += hits.len();
        let _ = tx.send(Msg::File(FileHits {
            path: entry.path().to_path_buf(),
            hits,
        }));
        if woke.elapsed() >= REFRESH {
            wake();
            woke = Instant::now();
        }
        if total >= MAX_HITS {
            let _ = tx.send(Msg::Finished { capped: true });
            return wake();
        }
    }
    let _ = tx.send(Msg::Finished { capped: false });
    wake();
}

/// Same family: a TypeScript pattern also runs on TSX files (parsed as TSX).
fn same_family(a: Lang, b: Lang) -> bool {
    let fam = |l: Lang| match l.name() {
        "tsx" => "typescript",
        n => n,
    };
    fam(a) == fam(b)
}

/// Files under `roots` whose language is in `lang`'s family, with that language.
fn lang_files(roots: &[PathBuf], lang: Lang) -> impl Iterator<Item = (PathBuf, Lang)> {
    let mut walk = ignore::WalkBuilder::new(roots.first().cloned().unwrap_or_default());
    for r in roots.iter().skip(1) {
        walk.add(r);
    }
    walk.build().flatten().filter_map(move |e| {
        if !e.file_type().is_some_and(|t| t.is_file()) {
            return None;
        }
        let l = language_for_path(e.path())?;
        same_family(l, lang).then(|| (e.into_path(), l))
    })
}

/// Structural walk: like [`search`] but with an ast-grep pattern.
fn search_structural(
    roots: &[PathBuf],
    lang: Lang,
    pattern: &str,
    cancel: &AtomicBool,
    tx: &mpsc::Sender<Msg>,
    wake: &dyn Fn(),
) {
    if let Err(e) = structural_find(lang, "", pattern) {
        let _ = tx.send(Msg::Failed(e));
        return wake();
    }
    let (mut total, mut woke) = (0, Instant::now());
    for (path, l) in lang_files(roots, lang) {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Ok(src) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(found) = structural_find(l, &src, pattern) else {
            continue;
        };
        if found.is_empty() {
            continue;
        }
        let hits: Vec<Hit> = found
            .iter()
            .take(MAX_PER_FILE)
            .map(|m| Hit {
                line: m.line,
                col: m.col,
                text: src
                    .lines()
                    .nth(m.line)
                    .unwrap_or_default()
                    .chars()
                    .take(PREVIEW_CHARS)
                    .collect(),
            })
            .collect();
        total += hits.len();
        let _ = tx.send(Msg::File(FileHits { path, hits }));
        if woke.elapsed() >= REFRESH {
            wake();
            woke = Instant::now();
        }
        if total >= MAX_HITS {
            let _ = tx.send(Msg::Finished { capped: true });
            return wake();
        }
    }
    let _ = tx.send(Msg::Finished { capped: false });
    wake();
}

/// The results tab: a header per file, a line per match, a summary.
fn rows(query: &Query, found: &[FileHits], state: &str) -> Vec<(String, Option<Jump>)> {
    let n: usize = found.iter().map(|f| f.hits.len()).sum();
    let mut out = vec![
        (
            format!(
                "{n} match{} in {} file{} for {:?}{state}",
                if n == 1 { "" } else { "es" },
                found.len(),
                if found.len() == 1 { "" } else { "s" },
                query.text
            ),
            None,
        ),
        (String::new(), None),
    ];
    for f in found {
        // Main root: relative; added roots: with the root's own name.
        let rel = match query.roots.iter().position(|r| f.path.starts_with(r)) {
            Some(0) => f.path.strip_prefix(&query.roots[0]).unwrap_or(&f.path),
            Some(i) => query.roots[i]
                .parent()
                .and_then(|p| f.path.strip_prefix(p).ok())
                .unwrap_or(&f.path),
            None => &f.path,
        };
        let first = f.hits.first().map(|h| Jump {
            path: f.path.clone(),
            line: h.line,
            col: h.col,
        });
        out.push((format!("{} ({})", rel.display(), f.hits.len()), first));
        for h in &f.hits {
            out.push((
                format!("  {:>5}:{:<3} {}", h.line + 1, h.col + 1, h.text.trim()),
                Some(Jump {
                    path: f.path.clone(),
                    line: h.line,
                    col: h.col,
                }),
            ));
        }
        out.push((String::new(), None));
    }
    out
}

impl App {
    /// Open the project-search bar, pre-filled with the selection.
    pub fn project_search_prompt(&mut self) {
        self.search_prompt_in(self.roots());
    }

    pub(crate) fn search_prompt_in(&mut self, roots: Vec<PathBuf>) {
        let seed = self
            .doc
            .editor
            .selected_text()
            .filter(|s| !s.contains('\n'))
            .unwrap_or_default();
        let label = search_label(&self.doc.editor.search_opts);
        self.open_prompt(PromptKind::ProjectSearch { roots }, &label, &seed);
    }

    /// Start searching the project for `text` with the find-bar toggles.
    pub fn start_project_search(&mut self, text: &str) {
        let roots = self.roots();
        self.search_in(roots, text);
    }

    pub(crate) fn search_in(&mut self, roots: Vec<PathBuf>, text: &str) {
        self.search_mode(roots, text, Mode::Text);
    }

    /// The language structural commands use: the current file's, else the
    /// last structural search's (from its results tab).
    fn structural_lang(&mut self) -> Option<Lang> {
        let last = match &self.search {
            SearchJob::Done { query, .. } | SearchJob::Running { query, .. } => match query.mode {
                Mode::Structural(l) => Some(l),
                Mode::Text => None,
            },
            SearchJob::Idle => None,
        };
        let l = self
            .doc
            .editor
            .buffer
            .path()
            .and_then(language_for_path)
            .or(last);
        if l.is_none() {
            self.doc.editor.message =
                Some("Structural search needs a file with a known language open".into());
        }
        l
    }

    /// `:sgrep PATTERN`: structural matches in files of the current language.
    pub fn start_structural_search(&mut self, pattern: &str) {
        if pattern.trim().is_empty() {
            self.doc.editor.message =
                Some("Usage: sgrep PATTERN (e.g. sgrep foo($A, $B); $$$ARGS = any number)".into());
            return;
        }
        let Some(lang) = self.structural_lang() else {
            return;
        };
        let roots = self.roots();
        self.search_mode(roots, pattern, Mode::Structural(lang));
    }

    /// `:srep PATTERN => REPLACEMENT`: rewrite structural matches through
    /// the refactor preview.
    pub fn structural_replace(&mut self, line: &str) {
        let Some((pat, with)) = line.split_once("=>") else {
            self.doc.editor.message = Some("Usage: srep PATTERN => REPLACEMENT".into());
            return;
        };
        let (pat, with) = (pat.trim(), with.trim());
        let Some(lang) = self.structural_lang() else {
            return;
        };
        if let Err(e) = structural_find(lang, "", pat) {
            self.doc.editor.message = Some(e);
            return;
        }
        // From the results tab, the searched roots; otherwise the project's.
        let roots = match &self.search {
            SearchJob::Done { query, .. } if self.doc.canon.is_none() => query.roots.clone(),
            _ => self.roots(),
        };
        let files: Vec<FilePatch> = lang_files(&roots, lang)
            .filter_map(|(p, l)| {
                let base = self.text_of(&p)?;
                let new = structural_replace(l, &base, pat, with).ok()??;
                (new != base).then(|| FilePatch::new(p, base, &new))
            })
            .collect();
        if files.is_empty() {
            self.doc.editor.message = Some(format!("No structural matches for {pat}"));
            return;
        }
        let title = format!("Structural replace {pat:?} with {with:?}");
        self.open_refactor(Preview::new(&title, Source::Search, files));
    }

    fn search_mode(&mut self, roots: Vec<PathBuf>, text: &str, mode: Mode) {
        if text.is_empty() {
            return;
        }
        let query = Query {
            text: text.to_owned(),
            opts: self.doc.editor.search_opts,
            mode,
            roots,
        };
        let (pattern, insensitive) = query.opts.pattern(text);
        let raw = text.to_owned();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let wake = self.wake.clone();
        let (roots, flag) = (query.roots.clone(), cancel.clone());
        let started = std::thread::Builder::new()
            .name("project-search".into())
            .spawn(move || {
                let w = || {
                    if let Some(w) = &wake {
                        w();
                    }
                };
                match mode {
                    Mode::Text => search(&roots, &pattern, insensitive, &flag, &tx, &w),
                    Mode::Structural(l) => search_structural(&roots, l, &raw, &flag, &tx, &w),
                }
            });
        if let Err(e) = started {
            self.doc.editor.message = Some(format!("search: {e}"));
            return;
        }
        self.open_results(&query.title(), rows(&query, &[], " (searching…)"));
        self.search = SearchJob::Running {
            query,
            rx,
            _cancel: Cancel(cancel),
            found: Vec::new(),
            drawn: Instant::now(),
        };
    }

    /// Take streamed results; refresh the tab now and then and at the end.
    pub(crate) fn poll_search(&mut self) {
        let SearchJob::Running {
            rx, found, drawn, ..
        } = &mut self.search
        else {
            return;
        };
        let mut end = None;
        let mut got = false;
        loop {
            match rx.try_recv() {
                Ok(Msg::File(f)) => {
                    found.push(f);
                    got = true;
                }
                Ok(Msg::Finished { capped }) => {
                    end = Some(Ok(capped));
                    break;
                }
                Ok(Msg::Failed(e)) => {
                    end = Some(Err(e));
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    end = Some(Ok(false));
                    break;
                }
            }
        }
        let refresh = got && drawn.elapsed() >= REFRESH;
        if refresh {
            *drawn = Instant::now();
        }
        match end {
            None if refresh => {
                if let SearchJob::Running { query, found, .. } = &self.search {
                    let r = rows(query, found, " (searching…)");
                    let title = query.title();
                    self.refresh_results(&title, r);
                }
            }
            None => {}
            Some(result) => {
                let SearchJob::Running { query, found, .. } =
                    std::mem::replace(&mut self.search, SearchJob::Idle)
                else {
                    return;
                };
                match result {
                    Ok(capped) => {
                        let note = if capped { " (stopped at 5000)" } else { "" };
                        self.refresh_results(&query.title(), rows(&query, &found, note));
                        let n: usize = found.iter().map(|f| f.hits.len()).sum();
                        self.toast(
                            crate::nav::Level::Info,
                            format!("Search done: {n} matches in {} files", found.len()),
                        );
                        self.doc.editor.message = Some(
                            match query.mode {
                                Mode::Text => {
                                    "Enter jumps to a match · :greprep WITH replaces them"
                                }
                                Mode::Structural(_) => {
                                    "Enter jumps to a match · :srep PATTERN => WITH rewrites them"
                                }
                            }
                            .into(),
                        );
                        self.search = SearchJob::Done { query, found };
                    }
                    Err(e) => self.toast(crate::nav::Level::Error, e),
                }
            }
        }
    }

    /// Update an open results tab in place, keeping its cursor.
    fn refresh_results(&mut self, title: &str, rows: Vec<(String, Option<Jump>)>) {
        let Some(i) = self.find_doc(|d| {
            d.canon.is_none()
                && d.editor.buffer.is_read_only()
                && d.editor.buffer.title().as_deref() == Some(title)
        }) else {
            return;
        };
        if let Some(d) = self.doc_at_mut(i) {
            let view = d.editor.view();
            let text: Vec<&str> = rows.iter().map(|(t, _)| t.as_str()).collect();
            d.replace_view(title, &text.join("\n"));
            d.editor.set_view(view);
            d.links = crate::doc::Links::Lines(rows.into_iter().map(|(_, j)| j).collect());
        }
    }

    /// Stop a running search (Esc in its tab, or a new search).
    pub fn stop_project_search(&mut self) {
        if let SearchJob::Running { query, found, .. } =
            std::mem::replace(&mut self.search, SearchJob::Idle)
        {
            self.refresh_results(&query.title(), rows(&query, &found, " (stopped)"));
            self.search = SearchJob::Done { query, found };
            self.doc.editor.message = Some("Search stopped".into());
        }
    }

    /// Replace every match of the last project search with `with`, through
    /// the refactor preview.
    pub fn project_replace(&mut self, with: &str) {
        let SearchJob::Done { query, found, .. } = &self.search else {
            self.doc.editor.message =
                Some("Search first (:grep or Alt-s), then :greprep WITH".into());
            return;
        };
        if let Mode::Structural(_) = query.mode {
            let line = format!("{} => {with}", query.text);
            return self.structural_replace(&line);
        }
        let re = match query.opts.compile(&query.text) {
            Ok(re) => re,
            Err(e) => {
                self.doc.editor.message = Some(format!("bad regex: {e}"));
                return;
            }
        };
        let expand = query.opts.regex;
        let title = format!("Replace {:?} with {with:?}", query.text);
        let paths: Vec<PathBuf> = found.iter().map(|f| f.path.clone()).collect();
        let files: Vec<FilePatch> = paths
            .into_iter()
            .filter_map(|p| {
                let base = self.text_of(&p)?;
                let new = skink_core::replace_in_text(&re, &base, with, expand);
                (new != base).then(|| FilePatch::new(p, base, &new))
            })
            .collect();
        self.open_refactor(Preview::new(&title, Source::Search, files));
    }
}

/// "Search project: " plus the active toggles (same keys as the find bar).
pub fn search_label(o: &SearchOptions) -> String {
    let mut l = String::from("Search project");
    if o.regex {
        l.push_str(" .*");
    }
    if o.case == skink_core::Case::Sensitive {
        l.push_str(" Aa");
    }
    if o.whole_word {
        l.push_str(" \\b");
    }
    l.push_str(": ");
    l
}
