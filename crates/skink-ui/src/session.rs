//! Per-project session: open tabs with their cursors, split panes, the file
//! tree and terminal folders, kept in the state dir. `skink` with no
//! arguments inside a project restores it; quitting saves it.

use crate::panes::{Panes, Shape};
use crate::{App, Purpose, SidebarView, Tab};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use skink_term::CommandSpec;
use std::path::{Path, PathBuf};

/// Whether this run saves a session on exit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    /// Opened on a file or outside a project: nothing is saved.
    Off,
    /// Started as `skink` inside `root`: saved there on exit.
    Project { root: PathBuf },
}

const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub version: u32,
    pub tabs: Vec<SavedTab>,
    pub active: usize,
    /// Indices into `tabs`.
    pub panes: Shape,
    pub tree: SavedTree,
    /// Debugger breakpoints and watch expressions.
    #[serde(default)]
    pub breakpoints: Vec<SavedBreakpoint>,
    #[serde(default)]
    pub watches: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedBreakpoint {
    pub path: PathBuf,
    /// 0-based.
    pub line: usize,
    pub kind: SavedBreakKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SavedBreakKind {
    Plain,
    Condition(String),
    HitCount(String),
    Log(String),
}

impl SavedBreakKind {
    fn from_kind(k: &skink_dap::BreakKind) -> Self {
        use skink_dap::BreakKind as B;
        match k {
            B::Plain => Self::Plain,
            B::Condition(c) => Self::Condition(c.clone()),
            B::HitCount(h) => Self::HitCount(h.clone()),
            B::Log(m) => Self::Log(m.clone()),
        }
    }

    fn kind(&self) -> skink_dap::BreakKind {
        use skink_dap::BreakKind as B;
        match self {
            Self::Plain => B::Plain,
            Self::Condition(c) => B::Condition(c.clone()),
            Self::HitCount(h) => B::HitCount(h.clone()),
            Self::Log(m) => B::Log(m.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SavedTab {
    /// 0-based cursor and first visible line.
    File {
        path: PathBuf,
        line: usize,
        col: usize,
        scroll: usize,
        #[serde(default)]
        pinned: bool,
    },
    /// An interactive shell, reopened in the folder it was in, or the
    /// program that said how to resume it (OSC 7577).
    Shell {
        cwd: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume: Option<crate::resume::Command>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SavedTree {
    Hidden,
    Shown {
        root: PathBuf,
        /// Roots added with `:addroot`.
        #[serde(default)]
        extra: Vec<PathBuf>,
    },
}

fn session_file(state_dir: &Path, root: &Path) -> PathBuf {
    let hash = Sha256::digest(root.to_string_lossy().as_bytes());
    let name: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
    state_dir.join("session").join(format!("{name}.json"))
}

/// The project `start` is inside (a `.git` or a manifest above it), if any.
pub fn project_of(start: &Path) -> Option<PathBuf> {
    // One marker list for lean mode, sessions and the tree (they drifted).
    crate::project_root_of(start)
}

/// Where a shell is now: its working folder on Linux, else where it started.
pub(crate) fn shell_cwd(pid: Option<u32>, started: &Path) -> PathBuf {
    #[cfg(target_os = "linux")]
    if let Some(cwd) = pid.and_then(|p| std::fs::read_link(format!("/proc/{p}/cwd")).ok()) {
        return cwd;
    }
    let _ = pid;
    started.to_path_buf()
}

/// Rewrite pane tab indices through `map` (saved index -> new index).
fn remap(s: &Shape, map: &[Option<usize>], fallback: usize) -> Shape {
    match s {
        Shape::Pane { tab, focused } => Shape::Pane {
            tab: map.get(*tab).copied().flatten().unwrap_or(fallback),
            focused: *focused,
        },
        Shape::Split {
            axis,
            share,
            first,
            second,
        } => Shape::Split {
            axis: *axis,
            share: *share,
            first: Box::new(remap(first, map, fallback)),
            second: Box::new(remap(second, map, fallback)),
        },
    }
}

impl App {
    /// `skink` with no arguments: inside a project (and with the
    /// `restoresession` setting on), keep and restore its session.
    pub fn start_session_here(&mut self) {
        if !self.settings.restore_session {
            return;
        }
        if let Some(root) = std::env::current_dir().ok().and_then(|d| project_of(&d)) {
            self.restore_session(root);
        }
    }

    /// What to save: files with a path and plain shells; views, previews and
    /// agents are left out.
    pub(crate) fn session_snapshot(&self) -> Saved {
        let mut tabs = Vec::new();
        let mut map = vec![None; self.tabs.len()];
        for (i, slot) in map.iter_mut().enumerate() {
            let saved = match &self.tabs[i] {
                Tab::Term(p) => match (&p.purpose, &p.shell_cwd, p.resume.saved()) {
                    (Purpose::Shell, _, Some(c)) if self.settings.resume_programs => {
                        Some(SavedTab::Shell {
                            cwd: p.cwd.clone(),
                            resume: Some(c.clone()),
                        })
                    }
                    (Purpose::Shell, Some(start), _) => Some(SavedTab::Shell {
                        cwd: shell_cwd(p.term.process_id(), start),
                        resume: None,
                    }),
                    _ => None,
                },
                Tab::Doc(_) => self.doc_at(i).and_then(|d| {
                    let path = d.canon.clone()?;
                    let e = &d.editor;
                    Some(SavedTab::File {
                        path,
                        line: e.cursor.line,
                        col: e.cursor.col,
                        scroll: e.scroll,
                        pinned: d.pin == crate::tabs::Pin::Pinned,
                    })
                }),
            };
            if let Some(t) = saved {
                *slot = Some(tabs.len());
                tabs.push(t);
            }
        }
        let tree = match &self.sidebar {
            Some(s) if s.view != SidebarView::Hidden => SavedTree::Shown {
                root: s.tree.root.clone(),
                extra: s.tree.extra.clone(),
            },
            _ => SavedTree::Hidden,
        };
        Saved {
            version: VERSION,
            active: map.get(self.active).copied().flatten().unwrap_or(0),
            panes: remap(&self.panes.shape(), &map, 0),
            tabs,
            tree,
            breakpoints: self
                .debug
                .saved()
                .into_iter()
                .map(|(path, line, kind)| SavedBreakpoint {
                    path,
                    line,
                    kind: SavedBreakKind::from_kind(&kind),
                })
                .collect(),
            watches: self.debug.watches.clone(),
        }
    }

    /// Save the session if this run keeps one.
    pub(crate) fn save_session(&self) {
        let (SessionState::Project { root }, Some(dir)) = (&self.session, &self.state_dir) else {
            return;
        };
        let file = session_file(dir, root);
        let saved = self.session_snapshot();
        if saved.tabs.is_empty() {
            let _ = std::fs::remove_file(file);
            return;
        }
        if let (Ok(json), Some(parent)) = (serde_json::to_string_pretty(&saved), file.parent())
            && std::fs::create_dir_all(parent).is_ok()
        {
            // Resume commands run later without asking: only the user may
            // read or change them.
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
            if let Ok(mut f) = o.open(&file) {
                #[cfg(unix)]
                let _ = f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600));
                let _ = std::io::Write::write_all(&mut f, json.as_bytes());
            }
        }
    }

    /// Start a terminal program again the way it said (OSC 7577), as the
    /// terminal's first process. False when it cannot be: its folder is
    /// gone (the spec says not to resume then), resuming is off, or it did
    /// not start (not retried).
    fn resume_program(&mut self, c: &crate::resume::Command, dir: &Path) -> bool {
        let cwd = c.cwd.clone().unwrap_or_else(|| dir.to_path_buf());
        let Some((program, args)) = c.argv.split_first() else {
            return false;
        };
        if !self.settings.resume_programs || !cwd.is_dir() {
            return false;
        }
        let spec = CommandSpec::new(program).args(args).cwd(cwd);
        if self.open_terminal(spec).is_err() {
            return false;
        }
        // Until it reports again, the record is the one it came back from.
        if let Some(crate::Tab::Term(p)) = self.tabs.get_mut(self.active)
            && let Some(pid) = p.term.process_id()
        {
            p.resume.held = crate::resume::Held::Command {
                pid,
                command: c.clone(),
            };
        }
        true
    }

    /// `skink` with no arguments in `root`: keep a session there and restore
    /// the last one. Returns whether anything was restored.
    pub fn restore_session(&mut self, root: PathBuf) -> bool {
        let file = self.state_dir.as_ref().map(|d| session_file(d, &root));
        let text = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok());
        let saved = text
            .as_deref()
            .and_then(|s| serde_json::from_str::<Saved>(s).ok())
            .filter(|s| s.version == VERSION);
        self.session = SessionState::Project { root: root.clone() };
        let Some(saved) = saved else {
            // Unreadable: keep it aside rather than overwrite it on quit.
            if let (Some(f), Some(_)) = (&file, &text) {
                let aside = f.with_extension("json.bad");
                let _ = std::fs::rename(f, &aside);
                self.toast(
                    crate::nav::Level::Warn,
                    format!(
                        "The last session could not be read; kept as {}",
                        aside.display()
                    ),
                );
            }
            return false;
        };
        self.apply_session(&saved);
        true
    }

    pub(crate) fn apply_session(&mut self, saved: &Saved) {
        self.debug.restore(
            saved
                .breakpoints
                .iter()
                .filter(|b| b.path.is_file())
                .map(|b| (b.path.clone(), b.line, b.kind.kind()))
                .collect(),
        );
        for w in &saved.watches {
            if !self.debug.watches.contains(w) {
                self.debug.watches.push(w.clone());
            }
        }
        let start_tabs = self.tabs.len();
        let mut map = Vec::with_capacity(saved.tabs.len());
        for t in &saved.tabs {
            let opened = match t {
                SavedTab::File {
                    path,
                    line,
                    col,
                    scroll,
                    pinned,
                } if path.is_file() => {
                    // May reuse the empty start-up tab, so check by path.
                    self.open_path(path);
                    let ok = self.doc.canon.as_ref() == Some(&crate::doc::canonical(path));
                    if ok {
                        let e = &mut self.doc.editor;
                        e.goto(Some(line + 1), Some(col + 1));
                        e.scroll = (*scroll).min(e.cursor.line);
                        if *pinned {
                            self.doc.pin = crate::tabs::Pin::Pinned;
                        }
                    }
                    ok
                }
                SavedTab::File { .. } => false,
                SavedTab::Shell { cwd, resume } => {
                    let dir = if cwd.is_dir() {
                        cwd.clone()
                    } else {
                        self.project_root()
                    };
                    let before = self.tabs.len();
                    let resumed = resume
                        .as_ref()
                        .is_some_and(|c| self.resume_program(c, &dir));
                    if !resumed {
                        self.open_terminal_or_report(CommandSpec::default_shell().cwd(dir));
                    }
                    self.tabs.len() > before
                }
            };
            map.push(opened.then_some(self.active));
        }
        let restored = map.iter().any(Option::is_some);
        // The empty start-up buffer goes once something was restored.
        let scratch_gone = restored
            && start_tabs == 1
            && !map.contains(&Some(0))
            && self
                .doc_at(0)
                .is_some_and(|d| d.canon.is_none() && !d.editor.buffer.is_dirty())
            && self.doc_count() > 1;
        if scratch_gone {
            self.close_tab(0);
            for m in map.iter_mut().flatten() {
                *m -= 1;
            }
        }
        if let SavedTree::Shown { root, extra } = &saved.tree
            && root.is_dir()
        {
            self.set_tree_root(root.clone(), true);
            if let Some(t) = self.tree_mut() {
                for r in extra.iter().filter(|r| r.is_dir()) {
                    t.add_root(r.clone());
                }
            }
            self.restore_tree_state();
            self.set_sidebar_view(SidebarView::Shown);
        }
        if !restored {
            return;
        }
        let fallback = self.tabs.len() - 1;
        let shape = remap(&saved.panes, &map, fallback);
        let active = map.get(saved.active).copied().flatten().unwrap_or(fallback);
        if let Some(p) = Panes::from_shape(&shape, self.tabs.len()) {
            self.panes = p;
        }
        let focused_tab = self
            .panes
            .pane(self.panes.focused())
            .map_or(active, |p| p.tab);
        self.switch_to(focused_tab);
        let missing = map.iter().filter(|m| m.is_none()).count();
        match missing {
            0 => self.toast(crate::nav::Level::Info, "Session restored"),
            n => self.toast(
                crate::nav::Level::Warn,
                format!("Session restored; {n} file(s) no longer exist"),
            ),
        }
    }
}
