//! Right-click menus for the text, its gutter, the file tree, the tabs and the
//! status line, and the "Refactor this" menu. They list the same actions as the menu bar and the palette; the click first selects
//! what it is about (the tab, the tree row, the place in the text).

use crate::git::{self, FileState};
use crate::menu::{DropKey, Dropdown, Entry, SEP, e, w};
use crate::{App, Overlay, SidebarView};
use ratatui::{
    Frame,
    crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind},
    layout::Position,
};
use skink_core::LineEnding;
use skink_term::CommandSpec;
use std::path::{Path, PathBuf};

pub struct ContextMenu {
    list: Dropdown,
    at: Position,
}

/// What was clicked; an index into [`CONTEXT_MENUS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spot {
    Text,
    /// Text that cannot be edited (help, previews, git views).
    View,
    Tree,
    Tab,
    TermTab,
    /// Inside a terminal whose program does not take the mouse.
    Terminal,
    Gutter,
    /// The status line's branch, file format and language server.
    Branch,
    Format,
    Server,
    /// Not a click: the `RefactorThis` action.
    Refactor,
}

/// Where an entry applies; [`App::applies`] decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Always,
    Selection,
    /// A problem on the cursor line.
    Problem,
    /// A link under the cursor.
    Link,
    /// A git change on the cursor line.
    Change,
    /// The cursor line folds.
    Fold,
    /// The text belongs to a file on disk.
    OnDisk,
    /// A language server has the file.
    Server,
    /// The project has a virtualenv, .envrc or mise config.
    Env,
    /// A language server has the file and the cursor is on a name.
    Symbol,
    /// The terminal's shell marks its prompts (OSC 133).
    Prompts,
    /// The terminal's program has finished.
    Finished,
    Lf,
    CrLf,
    TreeFile,
    /// The tree's file has git changes.
    TreeChanged,
}

// Which entries a menu shows is data: add a row, or a `When`.
pub static CONTEXT_MENUS: &[(&str, &[Entry])] = &[
    (
        "Text",
        &[
            w(When::Problem, "Quick fix…", "CodeActions"),
            SEP,
            w(When::Link, "Open link", "OpenLink"),
            w(When::Link, "Copy link", "CopyLink"),
            SEP,
            e("Cut", "Cut|CutLine"),
            e("Copy", "Copy|CopyLine"),
            e("Paste", "Paste"),
            e("Select all", "SelectAll"),
            SEP,
            w(When::Selection, "Toggle comment", "ToggleComment"),
            w(When::Selection, "Extract variable", ":extract var"),
            w(When::Selection, "Extract function", ":extract fn"),
            w(When::Selection, "Search the project for it", "FindInFiles"),
            w(When::Selection, "Sort lines", "SortLines"),
            SEP,
            w(When::Symbol, "Go to definition", "GotoDefinition"),
            w(When::Symbol, "Find references", "FindReferences"),
            w(When::Symbol, "Show hover", "Hover"),
            w(When::Symbol, "Rename symbol", "RenameSymbol"),
            e("Refactor this…", "RefactorThis"),
            w(When::Server, "Code actions", "CodeActions"),
            w(When::Server, "Format", "Format"),
            SEP,
            e("AI prompt", "AiPrompt"),
            w(When::OnDisk, "Toggle breakpoint", "ToggleBreakpoint"),
        ],
    ),
    (
        "View",
        &[
            w(When::Link, "Open link", "OpenLink"),
            w(When::Link, "Copy link", "CopyLink"),
            SEP,
            e("Copy", "Copy|CopyLine"),
            e("Select all", "SelectAll"),
            e("Find", "Find"),
        ],
    ),
    (
        "Tree",
        &[
            w(
                When::TreeFile,
                "Open in a split to the right",
                "TreeOpenRight",
            ),
            w(When::TreeFile, "Compare with the open file", "TreeCompare"),
            e("Search in this folder…", "TreeSearch"),
            e("Open a terminal here", "TreeTerminal"),
            SEP,
            w(When::TreeChanged, "Show git changes", "TreeDiff"),
            w(When::TreeChanged, "Stage", "TreeStage"),
            w(When::TreeChanged, "Revert (unsaved)", "TreeRevert"),
            SEP,
            e("New file…", "TreeNewFile"),
            e("New folder…", "TreeNewFolder"),
            SEP,
            e("Rename…", "TreeRename"),
            e("Delete…", "TreeTrash"),
            SEP,
            e("Copy path", "TreeCopyPath"),
            e("Copy relative path", "TreeCopyRelativePath"),
        ],
    ),
    (
        "Tab",
        &[
            e("Close", "Quit"),
            e("Close others", "CloseOthers"),
            e("Close to the right", "CloseRight"),
            e("Reopen closed tab", "ReopenClosedTab"),
            SEP,
            w(When::OnDisk, "Copy path", "CopyPath"),
            w(When::OnDisk, "Copy relative path", "CopyRelativePath"),
            w(When::OnDisk, "Show in the file tree", "RevealInTree"),
            w(When::OnDisk, "Compare with a file…", "command-edit:diff "),
            w(When::OnDisk, "Discard unsaved changes", ":discard"),
            SEP,
            e("Pin or unpin", "PinTab"),
            e("Split right", "VSplit"),
            e("Split down", "HSplit"),
        ],
    ),
    (
        "Terminal tab",
        &[
            e("Close", "CloseTerminal"),
            e("Close others", "CloseOthers"),
            e("Close to the right", "CloseRight"),
            SEP,
            w(When::Finished, "Start it again", ":restart-term"),
            e("New terminal", "NewTerminal"),
        ],
    ),
    (
        "Terminal",
        &[
            e("Paste", "TerminalPaste"),
            e("Search the history…", "TerminalHistory"),
            w(When::Prompts, "Select the last output", "SelectLastOutput"),
            w(When::Prompts, "Previous prompt", "PreviousPrompt"),
            w(When::Prompts, "Next prompt", "NextPrompt"),
            SEP,
            w(When::Finished, "Start it again", ":restart-term"),
            w(
                When::Finished,
                "Start it from scratch",
                ":restart-term fresh",
            ),
            e("New terminal", "NewTerminal"),
            e("Close", "CloseTerminal"),
        ],
    ),
    (
        "Gutter",
        &[
            w(When::OnDisk, "Toggle breakpoint", "ToggleBreakpoint"),
            w(
                When::OnDisk,
                "Breakpoint with a condition…",
                "command-edit:breakpoint if ",
            ),
            w(
                When::OnDisk,
                "Log message here…",
                "command-edit:breakpoint log ",
            ),
            SEP,
            w(When::Change, "Show change", "PeekHunk"),
            w(When::Change, "Stage change", "StageHunk"),
            w(When::Change, "Unstage change", "UnstageHunk"),
            w(When::Change, "Revert change", "RevertHunk"),
            SEP,
            w(When::Fold, "Fold or unfold", "ToggleFold"),
            e("Inline blame", "ToggleInlineBlame"),
        ],
    ),
    (
        "Branch",
        &[
            e("Switch branch", ":branches"),
            e("New branch…", "command-edit:branch "),
            SEP,
            e("Git panel", "GitPanel"),
            e("Log", ":log"),
        ],
    ),
    (
        "Format",
        &[
            e("Save as UTF-8", ":encoding utf-8"),
            e("Save in another encoding…", "command-edit:encoding "),
            e("Reopen in another encoding…", "command-edit:reopen "),
            SEP,
            w(When::CrLf, "Use LF line endings", ":set eol=lf"),
            w(When::Lf, "Use CRLF line endings", ":set eol=crlf"),
            SEP,
            e("Indent with tabs", ":set indent=tabs"),
            e("Indent with 2 spaces", ":set indent=2"),
            e("Indent with 4 spaces", ":set indent=4"),
            e("Convert indentation to spaces", ":reindent spaces"),
            e("Convert indentation to tabs", ":reindent tabs"),
        ],
    ),
    (
        "Server",
        &[
            e("Problems", "Problems"),
            SEP,
            e("Language server status", ":lsp"),
            e("Restart language server", ":lsp restart"),
            e("Language server log", ":lsp log"),
            SEP,
            w(When::Env, "Project environment", ":env"),
        ],
    ),
    (
        "Refactor",
        &[
            w(When::Symbol, "Rename symbol", "RenameSymbol"),
            w(When::Selection, "Extract variable", ":extract var"),
            w(When::Selection, "Extract function", ":extract fn"),
            w(When::Server, "From the language server…", ":refactorings"),
            SEP,
            w(When::Symbol, "Safe delete", ":safedelete"),
            w(When::OnDisk, "Move file…", "command-edit:mv "),
            e("Structural search…", "command-edit:sgrep "),
            SEP,
            e("Ask AI…", "AiPrompt"),
        ],
    ),
];

/// The link at char `col` of `line`: the target of a Markdown `[text](target)`,
/// or a bare web address.
pub fn link_at(line: &str, col: usize) -> Option<String> {
    let at = line.char_indices().nth(col).map(|(i, _)| i)?;
    let markdown = line.match_indices("](").find_map(|(mid, _)| {
        let start = line[..mid].rfind('[')?;
        let end = mid + 2 + line[mid + 2..].find(')')?;
        (start..=end)
            .contains(&at)
            .then(|| line[mid + 2..end].split_whitespace().next())?
    });
    let bare = || {
        ["https://", "http://"].iter().find_map(|s| {
            line.match_indices(s).find_map(|(start, _)| {
                let rest = &line[start..];
                let end = rest
                    .find(|c: char| c.is_whitespace() || "\"'<>`)]}".contains(c))
                    .unwrap_or(rest.len());
                let url = rest[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
                (start..start + url.len()).contains(&at).then_some(url)
            })
        })
    };
    markdown.or_else(bare).map(str::to_owned)
}

impl ContextMenu {
    /// Let the menu end above row `y` (borders are two rows).
    pub fn open_above(&mut self, y: u16) {
        self.at.y = y.saturating_sub(self.list.entries.len() as u16 + 2);
    }

    #[cfg(test)]
    pub fn labels(&self) -> Vec<&'static str> {
        self.list.entries.iter().map(|e| e.label).collect()
    }
}

impl App {
    pub(crate) fn open_context(&mut self, spot: Spot, at: Position) {
        let entries = CONTEXT_MENUS[spot as usize].1.iter();
        let list = Dropdown::new(entries.filter(|e| self.applies(e.when)));
        self.set_overlay(Overlay::Context(Box::new(ContextMenu { list, at })));
    }

    fn applies(&mut self, when: When) -> bool {
        let line = self.doc.editor.cursor.line;
        let eol = self.doc.editor.buffer.line_ending();
        match when {
            When::Always => true,
            When::Selection => self.doc.editor.selection().is_some(),
            When::Problem => self.doc.canon.as_deref().is_some_and(|p| {
                self.all_diags(p)
                    .iter()
                    .any(|d| (d.range.start.line..=d.range.end.line).contains(&line))
            }),
            When::Link => self.link_here().is_some(),
            When::Change => self.hunk_here().is_some(),
            When::Fold => self.doc.editor.fold_range_at(line).is_some(),
            When::OnDisk => self.doc.canon.is_some(),
            When::Server => self.lsp_path().is_some(),
            When::Env => self.penv.badge().is_some(),
            When::Symbol => self.lsp_path().is_some() && !self.word_at_cursor().is_empty(),
            When::Prompts => self
                .active_term()
                .is_some_and(|p| !p.term.marks().is_empty()),
            When::Finished => self.active_term().is_some_and(|p| p.exited()),
            When::Lf => eol == LineEnding::Lf,
            When::CrLf => eol == LineEnding::CrLf,
            When::TreeFile => self.tree_file().is_some(),
            When::TreeChanged => self.tree_file().is_some_and(|p| {
                self.tree_git_marks()
                    .and_then(|m| m.get(&p))
                    .is_some_and(|s| s != FileState::Ignored)
            }),
        }
    }

    fn link_here(&self) -> Option<String> {
        let ed = &self.doc.editor;
        link_at(&ed.buffer.line_text(ed.cursor.line), ed.cursor.col)
    }

    pub(crate) fn open_link_here(&mut self) {
        let base = self.doc.canon.as_deref().and_then(Path::parent);
        let base = base.map(Path::to_path_buf);
        match self.link_here() {
            Some(url) => self.open_link(&url, base.as_deref()),
            None => self.doc.editor.message = Some("No link at the cursor".into()),
        }
    }

    fn copy_said(&mut self, text: &str) {
        self.clip.set(text, self.osc52);
        self.editor_mut().message = Some(format!("copied {text}"));
    }

    pub(crate) fn copy_link_here(&mut self) {
        match self.link_here() {
            Some(url) => self.copy_said(&url),
            None => self.doc.editor.message = Some("No link at the cursor".into()),
        }
    }

    pub(crate) fn copy_doc_path(&mut self, relative: bool) {
        let Some(p) = self.doc.canon.clone() else {
            self.doc.editor.message = Some("Not a file on disk".into());
            return;
        };
        let root = self.project_root();
        let shown = match p.strip_prefix(&root) {
            Ok(rel) if relative => rel,
            _ => &p,
        };
        self.copy_said(&shown.to_string_lossy());
    }

    pub(crate) fn reveal_in_tree(&mut self) {
        let Some(p) = self.doc.canon.clone() else {
            self.doc.editor.message = Some("Not a file on disk".into());
            return;
        };
        if self.sidebar.is_none() {
            self.set_tree_root(self.project_root(), true);
        }
        self.set_sidebar_view(SidebarView::Focused);
        if let Some(t) = self.tree_mut() {
            t.reveal(&p);
        }
    }

    /// The clipboard into the active terminal (the menu's Paste: the editor's
    /// own Paste would go to the document behind it).
    pub(crate) fn terminal_paste(&mut self) {
        let Some(text) = self.clip.get() else {
            return self.toast(crate::nav::Level::Info, "The clipboard is empty");
        };
        if let Some(p) = self.active_term() {
            let _ = p.term.paste(&text);
        }
    }

    pub(crate) fn refactor_this(&mut self) {
        let m = self.areas.main;
        self.open_context(
            Spot::Refactor,
            Position::new(m.x + m.width / 3, m.y + m.height / 4),
        );
    }

    // ---- the tree's selected entry ------------------------------------------

    /// The selected entry, when it is a file.
    fn tree_file(&self) -> Option<PathBuf> {
        let n = self.tree()?.selected_node()?;
        (!n.is_dir()).then(|| n.path.clone())
    }

    /// Open the tree's file; true once it is the live document.
    fn open_tree_file(&mut self) -> bool {
        let Some(p) = self.tree_file() else {
            self.editor_mut().message = Some("Select a file in the tree".into());
            return false;
        };
        self.open_path(&p);
        !self.active_is_term() && self.doc.canon.as_deref() == Some(&*crate::doc::canonical(&p))
    }

    pub(crate) fn tree_open_right(&mut self) {
        if self.tree_file().is_some() {
            self.split(crate::panes::Axis::Columns);
        }
        self.open_tree_file();
    }

    pub(crate) fn tree_compare(&mut self) {
        if let Some(p) = self.tree_file() {
            self.diff_cmd(&[&p.to_string_lossy()]);
        }
    }

    pub(crate) fn tree_search(&mut self) {
        if let Some(dir) = self.tree().map(|t| t.target_dir()) {
            self.search_prompt_in(vec![dir]);
        }
    }

    pub(crate) fn tree_terminal(&mut self) {
        if let Some(dir) = self.tree().map(|t| t.target_dir()) {
            self.open_terminal_or_report(CommandSpec::default_shell().cwd(dir));
        }
    }

    pub(crate) fn tree_stage(&mut self) {
        match self.tree_file().as_deref().and_then(git::locate) {
            Some(f) => self.git_op(
                &format!("stage {}", f.rel),
                f.root,
                vec!["add".into(), "--".into(), f.rel],
            ),
            None => self.editor_mut().message = Some("no file to stage".into()),
        }
    }

    pub(crate) fn tree_diff(&mut self) {
        if self.open_tree_file() {
            self.diff_cmd(&[]);
        }
    }

    /// Put the index version in the file's tab, unsaved (Ctrl-Z undoes).
    pub(crate) fn tree_revert(&mut self) {
        if !self.open_tree_file() {
            return;
        }
        let base = self.doc.canon.as_deref().and_then(git::locate);
        self.doc.editor.message = Some(match base.map(|f| git::load_base(&f)) {
            Some(git::Base::Tracked { index, .. }) => {
                self.doc.editor.set_text(&index.replace("\r\n", "\n"));
                "Reverted to git's version: save to keep it, Ctrl-Z undoes".into()
            }
            _ => "git has no version of this file to go back to".into(),
        });
    }

    pub(crate) fn context_key(&mut self, ev: KeyEvent) {
        let Overlay::Context(c) = &mut self.overlay else {
            return;
        };
        match c.list.key(ev) {
            DropKey::Run(run) => self.run_menu_entry(run),
            DropKey::Close => self.set_overlay(Overlay::None),
            DropKey::Open(_) | DropKey::Used | DropKey::Other => {}
        }
    }

    /// Any press outside closes the menu; a right press there opens a new one.
    pub(crate) fn context_mouse(&mut self, m: MouseEvent) {
        let Overlay::Context(c) = &mut self.overlay else {
            return;
        };
        let item = c.list.entry_at(Position::new(m.column, m.row));
        match (m.kind, item) {
            (MouseEventKind::Moved | MouseEventKind::Drag(_), Some(i)) => c.list.item = i,
            (MouseEventKind::ScrollUp, _) => c.list.wheel(false),
            (MouseEventKind::ScrollDown, _) => c.list.wheel(true),
            (MouseEventKind::Down(MouseButton::Left), Some(i)) => {
                let run = c.list.entries[i].run;
                self.run_menu_entry(run);
            }
            (MouseEventKind::Down(b), None) => {
                self.set_overlay(Overlay::None);
                if b == MouseButton::Right {
                    self.handle_mouse(m);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn render_context(&mut self, frame: &mut Frame) {
        let Overlay::Context(c) = &self.overlay else {
            return;
        };
        let keys: Vec<String> = c
            .list
            .entries
            .iter()
            .map(|e| self.menu_key(e.run))
            .collect();
        let t = self.theme;
        if let Overlay::Context(c) = &mut self.overlay {
            let at = c.at;
            c.list.render(frame, &t, at, 0, &keys);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_under_the_cursor() {
        let md = "é see [docs](help/a.md \"t\") or (https://x.y/z).";
        for (name, line, col, want) in [
            ("before it", md, 3, None),
            ("markdown text", md, 7, Some("help/a.md")),
            ("markdown target", md, 16, Some("help/a.md")),
            ("bare", md, 34, Some("https://x.y/z")),
            ("after it", md, 46, None),
            ("no target", "[a]()", 1, None),
            ("past the end", "http://a.b", 10, None),
            ("trailing dot", "http://a.b.", 10, None),
        ] {
            assert_eq!(link_at(line, col).as_deref(), want, "{name}");
        }
    }
}
