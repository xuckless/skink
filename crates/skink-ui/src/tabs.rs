//! Tab housekeeping: pinning, closing several at once, reopening closed
//! files, and the lists behind the status line's breadcrumbs.

use crate::{App, Tab, picker};
use std::path::PathBuf;

const CLOSED_MAX: usize = 20;

/// Whether closing several tabs at once (and clicks) leave a tab alone.
/// Pinned tabs sit at the left end of the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pin {
    #[default]
    Unpinned,
    Pinned,
}

/// A file tab that was closed, for `ReopenClosedTab`.
pub struct Closed {
    path: PathBuf,
    view: skink_core::ViewState,
    tab: usize,
}

/// A part of the status line that opens a list (from the last frame).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Crumb {
    /// The file: others in its folder.
    File,
    /// Level `n` of the definitions around the cursor: its siblings.
    Scope(usize),
    /// Parts with a menu: the git branch, encoding and line endings, the
    /// language server.
    Menu(crate::context::Spot),
}

impl App {
    fn pin_of(&self, i: usize) -> Pin {
        self.doc_at(i).map_or(Pin::Unpinned, |d| d.pin)
    }

    /// The `PinTab` action.
    pub(crate) fn toggle_pin(&mut self) {
        if self.active_is_term() {
            self.doc.editor.message = Some("Only file tabs can be pinned".into());
            return;
        }
        self.doc.pin = match self.doc.pin {
            Pin::Unpinned => Pin::Pinned,
            Pin::Pinned => Pin::Unpinned,
        };
        // The last of the pinned tabs, or the first after them.
        let others = (0..self.tabs.len())
            .filter(|&i| i != self.cur_doc && self.pin_of(i) == Pin::Pinned)
            .count();
        self.move_tab(self.cur_doc, others);
    }

    /// Move a tab to another place in the bar.
    pub(crate) fn move_tab(&mut self, from: usize, to: usize) {
        let to = to.min(self.tabs.len() - 1);
        let t = self.tabs.remove(from);
        self.tabs.insert(to, t);
        let place = |i: usize| match i {
            i if i == from => to,
            i if from < i && i <= to => i - 1,
            i if to <= i && i < from => i + 1,
            i => i,
        };
        self.active = place(self.active);
        self.cur_doc = place(self.cur_doc);
        self.panes.renumber_tabs(place);
    }

    /// Close every tab in `pick` that needs no question: unsaved files,
    /// pinned tabs and running programs stay.
    fn close_several(&mut self, pick: impl Fn(usize) -> bool) {
        let mut unsaved = 0;
        for i in (0..self.tabs.len()).rev() {
            if !pick(i) || self.pin_of(i) == Pin::Pinned {
                continue;
            }
            match &self.tabs[i] {
                Tab::Term(p) if !p.exited() => continue,
                Tab::Term(_) => {}
                Tab::Doc(_) if self.doc_count() == 1 => continue,
                Tab::Doc(_) => {
                    if self.doc_at(i).is_some_and(|d| d.editor.buffer.is_dirty()) {
                        unsaved += 1;
                        continue;
                    }
                }
            }
            self.close_tab(i);
        }
        if unsaved > 0 {
            self.doc.editor.message = Some(match unsaved {
                1 => "1 tab with unsaved changes stays open".into(),
                n => format!("{n} tabs with unsaved changes stay open"),
            });
        }
    }

    pub(crate) fn close_other_tabs(&mut self) {
        let keep = self.active;
        self.close_several(|i| i != keep);
    }

    pub(crate) fn close_tabs_right(&mut self) {
        let from = self.active;
        self.close_several(|i| i > from);
    }

    /// Remember document tab `i`, which is about to close.
    pub(crate) fn note_closed(&mut self, i: usize) {
        let Some(d) = self.doc_at(i) else { return };
        let Some(path) = d.canon.clone().filter(|_| d.role.lean().is_none()) else {
            return;
        };
        let view = d.editor.view();
        self.closed.retain(|c| c.path != path);
        if self.closed.len() == CLOSED_MAX {
            self.closed.remove(0);
        }
        self.closed.push(Closed { path, view, tab: i });
    }

    /// The `ReopenClosedTab` action.
    pub(crate) fn reopen_closed_tab(&mut self) {
        while let Some(c) = self.closed.pop() {
            if !c.path.is_file()
                || self
                    .find_doc(|d| d.canon.as_ref() == Some(&c.path))
                    .is_some()
            {
                continue;
            }
            self.open_path(&c.path);
            if self.doc.canon.as_ref() == Some(&c.path) {
                self.doc.editor.set_view(c.view);
                // Unpinned tabs stay right of the pinned ones.
                let pinned = (0..self.tabs.len())
                    .filter(|&i| self.pin_of(i) == Pin::Pinned)
                    .count();
                self.move_tab(self.cur_doc, c.tab.max(pinned));
            }
            return;
        }
        self.doc.editor.message = Some("No closed file to reopen".into());
    }

    // ---- breadcrumbs -----------------------------------------------------

    /// The `SiblingFiles` action: files in this file's folder.
    pub(crate) fn sibling_files(&mut self) {
        let Some(dir) = self.doc.canon.as_ref().and_then(|p| p.parent()) else {
            self.doc.editor.message = Some("This buffer has no file yet".into());
            return;
        };
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        files.sort();
        let title = crate::view::home_relative(dir);
        let items = files
            .into_iter()
            .map(|p| picker::Item {
                label: p
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                detail: String::new(),
                tag: if self.doc.canon.as_ref() == Some(&p) {
                    "this file"
                } else {
                    ""
                },
                target: picker::Target::File(p),
            })
            .collect();
        self.open_crumb_list(&title, items);
    }

    /// The `SiblingSymbols` action: definitions beside the innermost one
    /// around the cursor.
    pub(crate) fn sibling_symbols(&mut self) {
        let depth = self.doc.scopes().len();
        match depth.checked_sub(1) {
            Some(d) => self.sibling_symbols_at(d),
            None => self.run_chain("Outline"),
        }
    }

    fn sibling_symbols_at(&mut self, depth: usize) {
        let Some(path) = self.doc.canon.clone() else {
            return;
        };
        let items = self
            .doc
            .scope_siblings(depth)
            .into_iter()
            .map(|(label, line)| picker::Item {
                label,
                detail: format!("line {}", line + 1),
                target: picker::Target::Location {
                    path: path.clone(),
                    line,
                    col: 0,
                },
                tag: "",
            })
            .collect();
        self.open_crumb_list("Symbols at this level", items);
    }

    fn open_crumb_list(&mut self, title: &str, items: Vec<picker::Item>) {
        let mut p = picker::Picker::choices(title, items);
        p.refresh_preview();
        self.set_overlay(crate::Overlay::Picker(Box::new(p)));
    }

    /// A click on the status line.
    fn crumb_at(&self, col: u16) -> Option<Crumb> {
        self.crumb_hits
            .iter()
            .find(|(x0, x1, _)| (*x0..*x1).contains(&col))
            .map(|h| h.2)
    }

    pub(crate) fn crumb_click(&mut self, col: u16) {
        match self.crumb_at(col) {
            Some(Crumb::File) => self.sibling_files(),
            Some(Crumb::Scope(n)) => self.sibling_symbols_at(n),
            Some(Crumb::Menu(_)) => self.crumb_menu(col),
            None => {}
        }
    }

    pub(crate) fn crumb_menu(&mut self, col: u16) {
        let spot = match self.crumb_at(col) {
            Some(Crumb::Menu(spot)) => spot,
            Some(Crumb::File) => crate::context::Spot::Tab,
            Some(Crumb::Scope(_)) | None => return,
        };
        let status = self.areas.status.y;
        self.open_context(spot, ratatui::layout::Position::new(col, status));
        if let crate::Overlay::Context(c) = &mut self.overlay {
            c.open_above(status);
        }
    }
}
