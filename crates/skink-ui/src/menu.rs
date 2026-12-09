//! The menu bar: File / Edit / Selection / View / Go / Code / AI / Git /
//! Run / Help over the app's actions and `:` commands, with submenus, each
//! entry with its key from the live keymap. `"menubar": true` (the default)
//! draws the titles on their own row above the tabs; a window too narrow for
//! them folds them into one `≡` menu. F10 opens it (from a document;
//! terminal tabs keep F10 for their programs), also when the bar is off.

use crate::{App, Overlay, context::When};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind},
    layout::{Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph},
};
use unicode_width::UnicodeWidthStr;

/// One menu entry: a label and what it runs (an action chain, or a `:`
/// command line), or a submenu. An empty label is a separator.
pub struct Entry {
    pub label: &'static str,
    pub run: &'static str,
    pub when: When,
    /// A submenu (empty for an entry that runs something).
    pub sub: &'static [Entry],
}

pub const fn e(label: &'static str, run: &'static str) -> Entry {
    w(When::Always, label, run)
}

/// An entry a right-click menu lists only where it applies.
pub const fn w(when: When, label: &'static str, run: &'static str) -> Entry {
    Entry {
        label,
        run,
        when,
        sub: &[],
    }
}

/// A submenu.
pub const fn s(label: &'static str, sub: &'static [Entry]) -> Entry {
    Entry {
        label,
        run: "",
        when: When::Always,
        sub,
    }
}

pub const SEP: Entry = e("", "");

const FILE: &[Entry] = &[
    e("New file", "AddTab"),
    e("New file at…", "command-edit:new "),
    e("New folder…", "command-edit:mkdir "),
    e("Open file or folder…", "OpenFile"),
    e("Quick open…", "QuickOpen"),
    e("Recent files", ":recent"),
    SEP,
    e("Save", "Save"),
    e("Save as…", "SaveAs"),
    e("Discard unsaved changes", ":discard"),
    s(
        "This file",
        &[
            e("Move or rename…", "command-edit:mv "),
            e("Compare with a file…", "command-edit:diff "),
            e("Copy path", "CopyPath"),
            e("Copy relative path", "CopyRelativePath"),
            e("Show in the file tree", "RevealInTree"),
        ],
    ),
    s(
        "Encoding and indentation",
        &[
            e("Save as UTF-8", ":encoding utf-8"),
            e("Save in another encoding…", "command-edit:encoding "),
            e("Reopen in another encoding…", "command-edit:reopen "),
            SEP,
            e("LF line endings", ":set eol=lf"),
            e("CRLF line endings", ":set eol=crlf"),
            SEP,
            e("Indent with tabs", ":set indent=tabs"),
            e("Indent with 2 spaces", ":set indent=2"),
            e("Indent with 4 spaces", ":set indent=4"),
            e("Convert indentation to spaces", ":reindent spaces"),
            e("Convert indentation to tabs", ":reindent tabs"),
        ],
    ),
    s(
        "Project",
        &[
            e("Add a folder…", "command-edit:addroot "),
            e("Remove a folder", ":removeroot"),
            e("Project environment", ":env"),
            e("Install what it needs", ":install ."),
        ],
    ),
    SEP,
    e("Settings", ":settings"),
    e("Plugins", ":packages"),
    e("Key bindings", ":keys"),
    e("Theme…", ":theme"),
    SEP,
    e("Reopen closed tab", "ReopenClosedTab"),
    e("Close tab", "Quit"),
    e("Close other tabs", "CloseOthers"),
    e("Quit Skink", ":qa"),
];

const EDIT: &[Entry] = &[
    e("Undo", "Undo"),
    e("Redo", "Redo"),
    SEP,
    e("Cut", "Cut|CutLine"),
    e("Copy", "Copy|CopyLine"),
    e("Paste", "Paste"),
    SEP,
    e("Find and replace", "Find"),
    e("Find next", "FindNext"),
    e("Find previous", "FindPrevious"),
    e("Replace all…", "command-edit:replace "),
    SEP,
    e("Search the project", "FindInFiles"),
    e("Replace in the project…", "command-edit:greprep "),
    e("Structural search…", "command-edit:sgrep "),
    e("Structural replace…", "command-edit:srep "),
    SEP,
    e("Toggle comment", "ToggleComment"),
    e("Format", "Format"),
    s(
        "Lines",
        &[
            e("Move up", "MoveLinesUp"),
            e("Move down", "MoveLinesDown"),
            e("Duplicate", "Duplicate|DuplicateLine"),
            e("Sort", "SortLines"),
            e("Indent", "IndentSelection"),
            e("Outdent", "OutdentSelection"),
        ],
    ),
    s(
        "Case",
        &[
            e("Upper case", "UpperCase"),
            e("Lower case", "LowerCase"),
            e("Title case", "TitleCase"),
        ],
    ),
    s(
        "Macros",
        &[e("Record or stop", "ToggleMacro"), e("Play", "PlayMacro")],
    ),
];

const SELECTION: &[Entry] = &[
    e("Select all", "SelectAll"),
    e("Expand selection", "ExpandSelection"),
    e("Shrink selection", "ShrinkSelection"),
    SEP,
    e("Add cursor at next match", "SpawnMultiCursor"),
    e("Add cursor above", "SpawnMultiCursorUp"),
    e("Add cursor below", "SpawnMultiCursorDown"),
    e("Remove extra cursors", "RemoveAllMultiCursors"),
];

const VIEW: &[Entry] = &[
    e("Command palette", "CommandPalette"),
    SEP,
    s(
        "Sidebar",
        &[
            e("File tree", "ToggleTree"),
            e("Hide or show", "ToggleSidebar"),
            e("Hidden files", "ToggleHiddenFiles"),
            e("Wider", "TreeWider"),
            e("Narrower", "TreeNarrower"),
        ],
    ),
    s(
        "Panels",
        &[
            e("Problems", "Problems"),
            e("Git panel", "GitPanel"),
            e("Debug panel", "DebugPanel"),
            e("Agent panel", "ToggleAgentDock"),
            e("Terminal at the bottom", "ToggleTerminalDock"),
            e("Messages", ":messages"),
        ],
    ),
    s(
        "Splits",
        &[
            e("Split right", "VSplit"),
            e("Split down", "HSplit"),
            e("Next split", "NextSplit"),
            e("Previous split", "PreviousSplit"),
            e("Bigger", "GrowSplit"),
            e("Smaller", "ShrinkSplit"),
            e("Close split", "Unsplit"),
            e("Only this one", ":only"),
        ],
    ),
    s(
        "Tabs",
        &[
            e("Next tab", "NextTab"),
            e("Previous tab", "PreviousTab"),
            e("First tab", "FirstTab"),
            e("Last tab", "LastTab"),
            e("Pin or unpin", "PinTab"),
            e("Close others", "CloseOthers"),
            e("Close to the right", "CloseRight"),
        ],
    ),
    SEP,
    e("Preview", "TogglePreview"),
    e("Zoom", "ToggleZoom"),
    e("Soft wrap", "ToggleSoftWrap"),
    e("Inline blame", "ToggleInlineBlame"),
    s(
        "Folding",
        &[
            e("Fold or unfold", "ToggleFold"),
            e("Fold all", "FoldAll"),
            e("Unfold all", "UnfoldAll"),
        ],
    ),
    s(
        "Font size",
        &[
            e("Bigger", "FontBigger"),
            e("Smaller", "FontSmaller"),
            e("Reset", "FontReset"),
        ],
    ),
];

const GO: &[Entry] = &[
    e("Go to file…", "QuickOpen"),
    e("Go to line…", "command-edit:goto "),
    e("Symbol in this file…", "Outline"),
    e("Symbol in the project…", "WorkspaceSymbols"),
    SEP,
    e("Definition", "GotoDefinition"),
    e("Declaration", "GotoDeclaration"),
    e("Type definition", "GotoTypeDefinition"),
    e("Implementations", "GotoImplementation"),
    e("Peek definition", "PeekDefinition"),
    e("References", "FindReferences"),
    SEP,
    e("Back", "JumpBack"),
    e("Forward", "JumpForward"),
    e("Matching bracket", "JumpToMatchingBrace"),
    SEP,
    e("Next problem", "NextDiagnostic"),
    e("Previous problem", "PreviousDiagnostic"),
    e("Next change", "NextHunk"),
    e("Previous change", "PreviousHunk"),
    s(
        "Nearby",
        &[
            e("Files in this folder", "SiblingFiles"),
            e("Definitions beside this one", "SiblingSymbols"),
        ],
    ),
];

const CODE: &[Entry] = &[
    e("Complete", "Complete"),
    e("Show hover", "Hover"),
    e("Code actions", "CodeActions"),
    e("Rename symbol", "RenameSymbol"),
    e("Format", "Format"),
    SEP,
    s(
        "Refactor",
        &[
            e("Refactor this…", "RefactorThis"),
            e("From the language server…", ":refactorings"),
            e("Extract variable", ":extract var"),
            e("Extract function", ":extract fn"),
            e("Safe delete", ":safedelete"),
            e("Move file…", "command-edit:mv "),
        ],
    ),
    s(
        "Language server",
        &[
            e("Status", ":lsp"),
            e("Restart", ":lsp restart"),
            e("Log", ":lsp log"),
        ],
    ),
];

const AI: &[Entry] = &[
    e("AI prompt", "AiPrompt"),
    e("Agent panel", "AgentPanel"),
    e("Send errors to the agent", "AgentSendErrors"),
    e("Review agent edits", "ReviewAgentEdits"),
    SEP,
    e("Agents", ":agents"),
    e("Check the agent", ":agents check"),
    e("Model…", "command-edit:model "),
];

const GIT: &[Entry] = &[
    e("Git panel", "GitPanel"),
    e("Commit…", ":commit"),
    e("Log", ":log"),
    SEP,
    s(
        "Changes",
        &[
            e("Next change", "NextHunk"),
            e("Previous change", "PreviousHunk"),
            e("Show change", "PeekHunk"),
            e("Stage change", "StageHunk"),
            e("Unstage change", "UnstageHunk"),
            e("Revert change", "RevertHunk"),
        ],
    ),
    s(
        "This file",
        &[
            e("Stage", ":stage"),
            e("Unstage", ":unstage"),
            e("Changes side by side", ":diff"),
            e("Blame", ":blame"),
            e("Inline blame", "ToggleInlineBlame"),
        ],
    ),
    s(
        "Branches",
        &[
            e("Switch branch", ":branches"),
            e("New branch…", "command-edit:branch "),
        ],
    ),
    s(
        "Stash",
        &[e("Stash changes", ":stash"), e("Stashes", ":stashes")],
    ),
    s(
        "Remote",
        &[e("Push", ":push"), e("Pull", ":pull"), e("Fetch", ":fetch")],
    ),
    s(
        "Merge conflicts",
        &[
            e("Open conflicted files", ":conflicts"),
            e("Next conflict", ":nextconflict"),
            e("Previous conflict", ":prevconflict"),
            e("Keep ours", ":ours"),
            e("Keep theirs", ":theirs"),
            e("Keep both", ":both"),
        ],
    ),
    s(
        "Review",
        &[
            e("Uncommitted changes", ":codereview"),
            e("Staged changes", ":codereview staged"),
            e("This branch", ":codereview branch"),
            e("Changes since…", "command-edit:codereview since "),
        ],
    ),
];

const RUN: &[Entry] = &[
    e("Run task…", "RunTask"),
    e("Run the last task again", "RerunTask"),
    e("Run a command…", "command-edit:run "),
    SEP,
    s(
        "Debug",
        &[
            e("Start or continue", "DebugContinue"),
            e("Stop", "DebugStop"),
            e("Pause", "DebugPause"),
            e("Step over", "DebugStepOver"),
            e("Step into", "DebugStepInto"),
            e("Step out", "DebugStepOut"),
            SEP,
            e("Toggle breakpoint", "ToggleBreakpoint"),
            e("Edit breakpoint", "EditBreakpoint"),
            e("Debug panel", "DebugPanel"),
        ],
    ),
    s(
        "Terminal",
        &[
            e("Terminal tab", "ToggleTerminal"),
            e("New terminal", "NewTerminal"),
            e("Terminal at the bottom", "ToggleTerminalDock"),
            e("Paste into the terminal", "TerminalPaste"),
            SEP,
            e("Restart finished terminal", ":restart-term"),
            e("Scrollback history", "TerminalHistory"),
            e("Select last output", "SelectLastOutput"),
            e("Previous prompt", "PreviousPrompt"),
            e("Next prompt", "NextPrompt"),
        ],
    ),
];

const HELP: &[Entry] = &[
    e("Help", ":help"),
    e("Every key", ":help keys"),
    e("Typed commands", ":help commands"),
    e("Command palette", "CommandPalette"),
    SEP,
    e("Check this setup", ":setup"),
    e("Messages", ":messages"),
    e("Update Skink", ":upgrade"),
];

pub static MENUS: &[(&str, &[Entry])] = &[
    ("File", FILE),
    ("Edit", EDIT),
    ("Selection", SELECTION),
    ("View", VIEW),
    ("Go", GO),
    ("Code", CODE),
    ("AI", AI),
    ("Git", GIT),
    ("Run", RUN),
    ("Help", HELP),
];

/// The bar folded into one `≡` menu (a narrow window): every menu as a
/// submenu.
static FOLDED: &[Entry] = &[
    s("File", FILE),
    s("Edit", EDIT),
    s("Selection", SELECTION),
    s("View", VIEW),
    s("Go", GO),
    s("Code", CODE),
    s("AI", AI),
    s("Git", GIT),
    s("Run", RUN),
    s("Help", HELP),
];

const FOLDED_TITLE: &str = "\u{2261}";

/// An open list of entries with one highlighted (never a separator): a menu
/// of the bar, or a right-click menu.
pub struct Dropdown {
    pub entries: Vec<&'static Entry>,
    pub item: usize,
    /// The first entry drawn: a list taller than the window scrolls so the
    /// highlighted entry stays in view.
    top: usize,
    /// The entry rows from the last frame (y, entry), for the mouse.
    hits: Vec<(u16, usize)>,
    rect: Rect,
}

/// What a key did to a [`Dropdown`].
pub enum DropKey {
    Run(&'static str),
    /// Open the submenu of entry `i`.
    Open(usize),
    Close,
    Used,
    Other,
}

impl Dropdown {
    /// Separators with nothing on one side are dropped.
    pub fn new(all: impl Iterator<Item = &'static Entry>) -> Self {
        let blank = |e: Option<&&Entry>| e.is_none_or(|e| e.label.is_empty());
        let mut entries: Vec<&'static Entry> = Vec::new();
        for entry in all {
            if !entry.label.is_empty() || !blank(entries.last()) {
                entries.push(entry);
            }
        }
        if blank(entries.last()) {
            entries.pop();
        }
        Self {
            entries,
            item: 0,
            top: 0,
            hits: Vec::new(),
            rect: Rect::default(),
        }
    }

    fn move_item(&mut self, by: isize) {
        let n = self.entries.len() as isize;
        let mut i = self.item as isize;
        for _ in 0..n {
            i = (i + by).rem_euclid(n);
            if !self.entries[i as usize].label.is_empty() {
                break;
            }
        }
        self.item = i as usize;
    }

    pub fn key(&mut self, ev: KeyEvent) -> DropKey {
        match ev.code {
            KeyCode::Esc | KeyCode::F(10) => return DropKey::Close,
            KeyCode::Up => self.move_item(-1),
            KeyCode::Down => self.move_item(1),
            KeyCode::Home => self.item = 0,
            KeyCode::End => self.item = self.entries.len() - 1,
            KeyCode::PageUp => self.move_by_page(-1),
            KeyCode::PageDown => self.move_by_page(1),
            KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Right
                if !self.entries[self.item].sub.is_empty() =>
            {
                return DropKey::Open(self.item);
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                return DropKey::Run(self.entries[self.item].run);
            }
            // A letter jumps to the next entry starting with it.
            KeyCode::Char(c) if !ev.modifiers.contains(KeyModifiers::CONTROL) => {
                let c = c.to_ascii_lowercase();
                let n = self.entries.len();
                let hit = (1..=n).map(|d| (self.item + d) % n).find(|&i| {
                    self.entries[i]
                        .label
                        .chars()
                        .next()
                        .is_some_and(|f| f.to_ascii_lowercase() == c)
                });
                if let Some(i) = hit {
                    self.item = i;
                }
            }
            _ => return DropKey::Other,
        }
        DropKey::Used
    }

    /// The rows the list had in the last frame (all of them before the first).
    fn rows(&self) -> usize {
        match self.rect.height {
            0 => self.entries.len(),
            h => usize::from(h.saturating_sub(2)).max(1),
        }
    }

    fn move_by_page(&mut self, dir: isize) {
        let page = self.rows().saturating_sub(1).max(1) as isize;
        let last = self.entries.len() as isize - 1;
        self.item = (self.item as isize + dir * page).clamp(0, last) as usize;
        // Never land on a separator.
        if self.entries[self.item].label.is_empty() {
            self.move_item(dir.signum());
        }
    }

    /// The wheel: move the highlight, which scrolls a long list.
    pub fn wheel(&mut self, down: bool) {
        self.move_item(if down { 1 } else { -1 });
    }

    /// The entry drawn at `pos`.
    pub fn entry_at(&self, pos: Position) -> Option<usize> {
        self.hits
            .iter()
            .find(|(y, _)| *y == pos.y)
            .filter(|_| self.rect.contains(pos))
            .map(|(_, i)| *i)
    }

    /// The screen row of entry `i` in the last frame.
    fn row_of(&self, i: usize) -> Option<u16> {
        self.hits.iter().find(|(_, e)| *e == i).map(|(y, _)| *y)
    }

    /// The box's width for these keys.
    fn width(&self, keys: &[String]) -> u16 {
        let lw = self
            .entries
            .iter()
            .map(|e| e.label.width())
            .max()
            .unwrap_or(4);
        let kw = keys.iter().map(|k| k.width()).max().unwrap_or(0);
        (lw + kw + 6) as u16
    }

    /// Draw the list near `at`, moved to fit the window but never above row
    /// `min_y` (the menu bar stays visible).
    pub fn render(
        &mut self,
        frame: &mut Frame,
        t: &crate::theme::Theme,
        at: Position,
        min_y: u16,
        keys: &[String],
    ) {
        let full = frame.area();
        let width = self.width(keys).min(full.width);
        let entries = &self.entries;
        let height = (entries.len() as u16 + 2).min(full.bottom().saturating_sub(min_y));
        let rect = Rect {
            x: at.x.min(full.right().saturating_sub(width)),
            y: at.y.min(full.bottom().saturating_sub(height)),
            width,
            height,
        };
        self.rect = rect;
        frame.render_widget(Clear, rect);
        let block = Block::new()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(t.c(t.blue)))
            .style(Style::new().bg(t.c(t.bg_popup)).fg(t.c(t.fg)));
        let inner = block.inner(rect);
        frame.render_widget(block, rect);
        // Scroll so the highlighted entry is in view.
        let rows = usize::from(inner.height);
        if self.item < self.top {
            self.top = self.item;
        } else if self.item >= self.top + rows {
            self.top = self.item + 1 - rows;
        }
        self.top = self.top.min(entries.len().saturating_sub(rows));
        let top = self.top;
        let more = Style::new().fg(t.c(t.blue)).bg(t.c(t.bg_popup));
        let arrow_x = rect.right().saturating_sub(3);
        if top > 0 {
            frame.render_widget(
                Paragraph::new("\u{25b2}").style(more),
                Rect::new(arrow_x, rect.y, 1, 1),
            );
        }
        if top + rows < entries.len() {
            frame.render_widget(
                Paragraph::new("\u{25bc}").style(more),
                Rect::new(arrow_x, rect.bottom().saturating_sub(1), 1, 1),
            );
        }
        self.hits.clear();
        for (i, (entry, key)) in entries.iter().zip(keys).enumerate().skip(top).take(rows) {
            let y = inner.y + (i - top) as u16;
            let row = Rect {
                y,
                height: 1,
                ..inner
            };
            if entry.label.is_empty() {
                frame.render_widget(
                    Paragraph::new("─".repeat(inner.width as usize))
                        .style(Style::new().fg(t.c(t.guide))),
                    row,
                );
                continue;
            }
            self.hits.push((y, i));
            let selected = i == self.item;
            let bg = t.c(if selected { t.bg_sel } else { t.bg_popup });
            let pad = (inner.width as usize).saturating_sub(entry.label.width() + key.width() + 2);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(
                        format!(" {}{}", entry.label, " ".repeat(pad)),
                        Style::new().fg(t.c(if selected { t.fg } else { t.fg_dim })),
                    ),
                    Span::styled(format!("{key} "), Style::new().fg(t.c(t.comment))),
                ]))
                .style(Style::new().bg(bg)),
                row,
            );
        }
    }
}

/// What the bar holds: every menu, or (a narrow window) one `≡` menu with
/// the others as submenus.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bar {
    Full,
    Folded,
}

static FOLDED_BAR: &[(&str, &[Entry])] = &[(FOLDED_TITLE, FOLDED)];

impl Bar {
    /// Space each side of a title.
    const PAD: u16 = 2;

    /// Folded when the titles do not fit the window.
    pub fn for_width(width: u16) -> Bar {
        match width >= Bar::Full.width() {
            true => Bar::Full,
            false => Bar::Folded,
        }
    }

    pub fn menus(self) -> &'static [(&'static str, &'static [Entry])] {
        match self {
            Bar::Full => MENUS,
            Bar::Folded => FOLDED_BAR,
        }
    }

    /// The titles' columns (padded, after one space).
    pub fn width(self) -> u16 {
        self.menus()
            .iter()
            .map(|(n, _)| n.width() as u16 + 2 * Bar::PAD)
            .sum::<u16>()
            + 1
    }

    /// The titles: (x0, x1, menu) from `x`.
    pub fn titles(self, x: u16) -> Vec<(u16, u16, usize)> {
        let mut at = x + 1;
        self.menus()
            .iter()
            .enumerate()
            .map(|(i, (name, _))| {
                let w = name.width() as u16 + 2 * Bar::PAD;
                let r = (at, at + w, i);
                at += w;
                r
            })
            .collect()
    }
}

/// An open menu of the bar: its list, then each submenu opened from it.
pub struct Menu {
    pub bar: Bar,
    pub menu: usize,
    levels: Vec<Dropdown>,
}

impl Menu {
    pub fn new(bar: Bar, menu: usize) -> Self {
        let menus = bar.menus();
        let menu = menu.min(menus.len() - 1);
        Self {
            bar,
            menu,
            levels: vec![Dropdown::new(menus[menu].1.iter())],
        }
    }

    fn switch(&mut self, by: isize) {
        let n = self.bar.menus().len() as isize;
        *self = Menu::new(self.bar, (self.menu as isize + by).rem_euclid(n) as usize);
    }

    fn last(&mut self) -> &mut Dropdown {
        self.levels.last_mut().expect("a menu has its list")
    }

    /// Open the submenu of entry `i` of level `level`, closing deeper ones.
    fn open_sub(&mut self, level: usize, i: usize) {
        self.levels.truncate(level + 1);
        self.levels[level].item = i;
        let entry = self.levels[level].entries[i];
        self.levels.push(Dropdown::new(entry.sub.iter()));
    }

    /// The deepest list under `pos` and its entry there.
    fn hit(&self, pos: Position) -> Option<(usize, Option<usize>)> {
        (0..self.levels.len())
            .rev()
            .find(|&l| self.levels[l].rect.contains(pos))
            .map(|l| (l, self.levels[l].entry_at(pos)))
    }
}

impl App {
    /// This terminal cannot send the key `k` (a name from `bindings()`).
    pub(crate) fn key_lost(&self, k: &str) -> bool {
        skink_config::parse_key(k).is_some_and(|spec| self.keys_protocol.lost(&spec))
    }

    /// The shortest key that runs `run` (an action chain), readable.
    pub(crate) fn menu_key(&self, run: &str) -> String {
        if run.starts_with(':') || run.is_empty() {
            return String::new();
        }
        let first = run.split('|').next().unwrap_or(run);
        self.keymap
            .bindings()
            .into_iter()
            .filter(|(_, c)| c == run || c.split(['|', ',']).any(|n| n.trim() == first))
            .map(|(k, _)| k)
            .filter(|k| !self.key_lost(k))
            // The chord people know (Ctrl-S) over a function key (F2).
            .min_by_key(|k| (k.starts_with('F'), k.len(), k.clone()))
            .unwrap_or_default()
    }

    /// The bar for the window now: as drawn, or (hidden) as F10 draws it
    /// over the tab bar.
    fn bar(&self) -> Bar {
        Bar::for_width(self.areas.top.width)
    }

    /// The `Menu` action (F10).
    pub(crate) fn open_menu(&mut self) {
        let bar = self.bar();
        self.set_overlay(Overlay::Menu(Box::new(Menu::new(bar, 0))));
    }

    fn menu(&mut self) -> Option<&mut Menu> {
        match &mut self.overlay {
            Overlay::Menu(m) => Some(m),
            _ => None,
        }
    }

    /// Close the menu and run an entry's action.
    pub(crate) fn run_menu_entry(&mut self, run: &'static str) {
        self.set_overlay(Overlay::None);
        match run.strip_prefix(':') {
            Some(cmd) => self.run_command(cmd),
            None if run.is_empty() => {}
            None => self.run_chain(run),
        }
    }

    pub(crate) fn menu_key_event(&mut self, ev: KeyEvent) {
        let Some(m) = self.menu() else { return };
        let nested = m.levels.len() > 1;
        match ev.code {
            KeyCode::Left if nested => {
                m.levels.pop();
                return;
            }
            KeyCode::Esc if nested => {
                m.levels.pop();
                return;
            }
            KeyCode::Left | KeyCode::BackTab => return m.switch(-1),
            KeyCode::Tab => return m.switch(1),
            _ => {}
        }
        let level = m.levels.len() - 1;
        match m.last().key(ev) {
            DropKey::Run(run) => self.run_menu_entry(run),
            DropKey::Open(i) => m.open_sub(level, i),
            DropKey::Close => self.set_overlay(Overlay::None),
            DropKey::Other if ev.code == KeyCode::Right => m.switch(1),
            DropKey::Used | DropKey::Other => {}
        }
    }

    /// Where the bar is drawn: at the left of the tab bar, or over the
    /// whole tab bar while a menu is open and the bar is off.
    pub(crate) fn menu_bar_area(&self) -> Rect {
        if self.areas.menu.height > 0 {
            self.areas.menu
        } else {
            self.areas.top
        }
    }

    /// A click or hover with a menu open, or a click on the visible bar.
    /// True when the mouse event was the menu's.
    pub(crate) fn menu_mouse(&mut self, m: MouseEvent) -> bool {
        let pos = Position::new(m.column, m.row);
        let area = self.menu_bar_area();
        let shown = self.areas.menu.height > 0;
        let open = matches!(self.overlay, Overlay::Menu(_));
        let bar = match &self.overlay {
            Overlay::Menu(menu) => menu.bar,
            _ => self.bar(),
        };
        let on_bar = area.height > 0 && area.contains(pos);
        let title = bar
            .titles(area.x)
            .into_iter()
            .find(|(x0, x1, _)| (*x0..*x1).contains(&m.column))
            .map(|(_, _, i)| i)
            .filter(|_| on_bar);
        let down = matches!(m.kind, MouseEventKind::Down(MouseButton::Left));
        if !open {
            // The visible bar opens a menu.
            if down && shown && on_bar {
                if let Some(i) = title {
                    self.set_overlay(Overlay::Menu(Box::new(Menu::new(bar, i))));
                }
                return true;
            }
            return false;
        }
        let Some(menu) = self.menu() else {
            return false;
        };
        let hit = menu.hit(pos);
        match m.kind {
            MouseEventKind::Moved | MouseEventKind::Drag(_) => match hit {
                // Hovering the entry whose submenu is open keeps it.
                Some((l, Some(i))) if menu.levels[l].item == i && menu.levels.len() > l + 1 => {}
                Some((l, Some(i))) => {
                    menu.levels.truncate(l + 1);
                    menu.levels[l].item = i;
                    if !menu.levels[l].entries[i].sub.is_empty() {
                        menu.open_sub(l, i);
                    }
                }
                Some((_, None)) => {}
                None => {
                    if let Some(t) = title
                        && t != menu.menu
                    {
                        *menu = Menu::new(bar, t);
                    }
                }
            },
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let level = match hit {
                    Some((l, _)) => l,
                    None => menu.levels.len() - 1,
                };
                menu.levels.truncate(level + 1);
                menu.levels[level].wheel(matches!(m.kind, MouseEventKind::ScrollDown));
            }
            _ if down => match (hit, title) {
                (Some((l, Some(i))), _) if !menu.levels[l].entries[i].sub.is_empty() => {
                    menu.open_sub(l, i);
                }
                (Some((l, Some(i))), _) => {
                    let run = menu.levels[l].entries[i].run;
                    self.run_menu_entry(run);
                }
                (Some((_, None)), _) => {}
                (None, Some(t)) if t != menu.menu => *menu = Menu::new(bar, t),
                (None, _) => self.set_overlay(Overlay::None),
            },
            _ => {}
        }
        true
    }

    /// An entry's key column: its key, or `›` for a submenu.
    fn entry_key(&self, e: &Entry) -> String {
        match e.sub.is_empty() {
            true => self.menu_key(e.run),
            false => "\u{203a}".into(),
        }
    }

    /// The bar (always when `"menubar"` is on; over the tab bar while a menu
    /// is open otherwise) and the open menu's lists.
    pub(crate) fn render_menu(&mut self, frame: &mut Frame) {
        let t = self.theme;
        let (bar, open) = match &self.overlay {
            Overlay::Menu(m) => (m.bar, Some(m.menu)),
            _ => (self.bar(), None),
        };
        let area = self.menu_bar_area();
        if area.height == 0 || (open.is_none() && self.areas.menu.height == 0) {
            return;
        }
        let bar_style = Style::new().bg(t.c(t.bg_dark)).fg(t.c(t.fg_dim));
        let pad = " ".repeat(Bar::PAD as usize);
        let mut spans = vec![Span::styled(" ", bar_style)];
        for (i, (name, _)) in bar.menus().iter().enumerate() {
            let style = if open == Some(i) {
                Style::new()
                    .bg(t.c(t.bg_sel))
                    .fg(t.c(t.fg))
                    .add_modifier(Modifier::BOLD)
            } else {
                bar_style
            };
            spans.push(Span::styled(format!("{pad}{name}{pad}"), style));
        }
        frame.render_widget(Clear, area);
        frame.render_widget(Paragraph::new(Line::from(spans)).style(bar_style), area);
        let Some(menu_i) = open else {
            return;
        };
        let (x0, _, _) = bar.titles(area.x)[menu_i];
        let below = area.bottom();
        let full = frame.area();
        let Overlay::Menu(m) = &self.overlay else {
            return;
        };
        let keys: Vec<Vec<String>> = m
            .levels
            .iter()
            .map(|l| l.entries.iter().map(|e| self.entry_key(e)).collect())
            .collect();
        let Overlay::Menu(m) = &mut self.overlay else {
            return;
        };
        let mut at = Position::new(x0, below);
        for (l, keys) in keys.iter().enumerate() {
            if l > 0 {
                // Beside the parent's entry: to the right, or to the left
                // when that does not fit.
                let parent = &m.levels[l - 1];
                let y = parent.row_of(parent.item).unwrap_or(parent.rect.y);
                let w = m.levels[l].width(keys);
                let x = match parent.rect.right() + w <= full.right() {
                    true => parent.rect.right(),
                    false => parent.rect.x.saturating_sub(w),
                };
                at = Position::new(x, y.saturating_sub(1));
            }
            m.levels[l].render(frame, &t, at, below, keys);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{APP_ACTIONS, COMMANDS};

    #[test]
    fn every_menu_entry_runs_something_real() {
        fn check(menu: &str, entries: &[Entry], r: &skink_core::CommandRegistry) {
            assert!(
                !entries.first().unwrap().label.is_empty(),
                "{menu} starts with a separator"
            );
            for e in entries {
                if !e.sub.is_empty() {
                    check(&format!("{menu} > {}", e.label), e.sub, r);
                    continue;
                }
                if e.label.is_empty() || e.run.starts_with("command-edit:") {
                    continue;
                }
                match e.run.strip_prefix(':') {
                    Some(cmd) => {
                        let name = cmd.split_whitespace().next().unwrap();
                        assert!(
                            COMMANDS.iter().any(|c| c.name == name),
                            "{menu} > {}: no :{name}",
                            e.label
                        );
                    }
                    None => {
                        for a in e.run.split('|') {
                            assert!(
                                r.get(a).is_some() || APP_ACTIONS.iter().any(|x| x.name == a),
                                "{menu} > {}: no action {a}",
                                e.label
                            );
                        }
                    }
                }
            }
        }
        let r = skink_core::CommandRegistry::builtin();
        for (menu, entries) in MENUS.iter().chain(crate::context::CONTEXT_MENUS) {
            check(menu, entries, &r);
        }
    }
}
