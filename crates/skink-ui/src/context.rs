//! Right-click menus for the text, the file tree and the tabs. They list the
//! same actions as the menu bar and the palette; the click first selects
//! what it is about (the tab, the tree row, the place in the text).

use crate::menu::{DropKey, Dropdown, Entry, SEP, e};
use crate::{App, Overlay};
use ratatui::{
    Frame,
    crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind},
    layout::Position,
};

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
}

pub static CONTEXT_MENUS: &[(&str, &[Entry])] = &[
    (
        "Text",
        &[
            e("Cut", "Cut|CutLine"),
            e("Copy", "Copy|CopyLine"),
            e("Paste", "Paste"),
            e("Select all", "SelectAll"),
            SEP,
            e("Go to definition", "GotoDefinition"),
            e("Find references", "FindReferences"),
            e("Show hover", "Hover"),
            e("Rename symbol", "RenameSymbol"),
            e("Code actions", "CodeActions"),
            e("Format", "Format"),
            SEP,
            e("AI prompt", "AiPrompt"),
            e("Toggle breakpoint", "ToggleBreakpoint"),
        ],
    ),
    (
        "View",
        &[
            e("Copy", "Copy|CopyLine"),
            e("Select all", "SelectAll"),
            e("Find", "Find"),
        ],
    ),
    (
        "Tree",
        &[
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
            e("New terminal", "NewTerminal"),
        ],
    ),
];

impl App {
    pub(crate) fn open_context(&mut self, spot: Spot, at: Position) {
        self.set_overlay(Overlay::Context(Box::new(ContextMenu {
            list: Dropdown::new(CONTEXT_MENUS[spot as usize].1),
            at,
        })));
    }

    pub(crate) fn context_key(&mut self, ev: KeyEvent) {
        let Overlay::Context(c) = &mut self.overlay else {
            return;
        };
        match c.list.key(ev) {
            DropKey::Run(run) => self.run_menu_entry(run),
            DropKey::Close => self.set_overlay(Overlay::None),
            DropKey::Used | DropKey::Other => {}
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
            let at = (c.at.x, c.at.y);
            c.list.render(frame, &t, at, &keys);
        }
    }
}
