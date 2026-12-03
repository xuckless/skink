//! The start screen: quick actions, recent projects and recent files, drawn
//! in an empty buffer that has no file. Typing anything makes the buffer
//! non-empty, which is what makes it go away.

use crate::{App, Overlay, doc::DocKind, doc::DocRole};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};
use std::path::{Path, PathBuf};
use unicode_width::UnicodeWidthStr;

const PROJECTS: usize = 5;
const FILES: usize = 8;
/// Recent files looked at to find recent projects (a few disk lookups each).
const SCAN: usize = 12;

/// Label and what it runs (like a menu entry).
const ACTIONS: &[(&str, &str)] = &[
    ("All commands", "CommandPalette"),
    ("Command line", "command-edit:"),
    ("Find a file", "QuickOpen"),
    ("Open a file or folder", "OpenFile"),
    ("New file", "command-edit:new "),
    ("File tree", "ToggleTree"),
    ("SSH connections", ":remotes"),
    ("Packages", ":packages"),
    ("Theme", ":theme"),
    ("Settings", ":settings"),
    ("Setup check", ":setup"),
    ("Help", ":help"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Run(&'static str),
    Folder(PathBuf),
    File(PathBuf),
}

struct Item {
    label: String,
    detail: String,
    target: Target,
}

/// Recent projects, found from the recent files. Kept until that list changes.
#[derive(Default)]
enum Projects {
    #[default]
    Unknown,
    For {
        newest: Option<PathBuf>,
        roots: Vec<PathBuf>,
    },
}

/// Which row the arrow keys are on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Selected {
    /// None: Enter is an ordinary new line.
    #[default]
    None,
    Row(usize),
}

#[derive(Default)]
pub struct Start {
    projects: Projects,
    selected: Selected,
    /// Rows drawn last: y, left and right edge, item.
    hits: Vec<(u16, u16, u16, usize)>,
}

fn name_of(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

impl App {
    /// The live document is an empty one nobody has used yet.
    pub(crate) fn on_start_screen(&self) -> bool {
        let b = &self.doc.editor.buffer;
        b.len_chars() == 0
            && b.path().is_none()
            && b.title().is_none()
            && matches!(self.doc.kind, DocKind::Text)
            && matches!(self.doc.role, DocRole::Normal)
            && !self.lean_process()
    }

    fn recent_projects(&mut self) -> Vec<PathBuf> {
        let newest = self.recent.first().cloned();
        if let Projects::For { newest: n, roots } = &self.start.projects
            && *n == newest
        {
            return roots.clone();
        }
        let mut roots: Vec<PathBuf> = Vec::new();
        let mut dirs: Vec<&Path> = Vec::new();
        for dir in self.recent.iter().take(SCAN).filter_map(|p| p.parent()) {
            if dirs.contains(&dir) {
                continue;
            }
            dirs.push(dir);
            if let Some(r) = crate::project_root_of(dir)
                && !roots.contains(&r)
            {
                roots.push(r);
            }
        }
        roots.truncate(PROJECTS);
        self.start.projects = Projects::For {
            newest,
            roots: roots.clone(),
        };
        roots
    }

    /// Headed groups of rows.
    fn start_groups(&mut self) -> Vec<(&'static str, Vec<Item>)> {
        let actions = ACTIONS
            .iter()
            .map(|(label, run)| Item {
                label: (*label).into(),
                detail: match self.menu_key(run) {
                    key if key.is_empty() => {
                        let cmd = run.trim_start_matches("command-edit:");
                        format!(":{}", cmd.trim_start_matches(':').trim())
                    }
                    key => key,
                },
                target: Target::Run(run),
            })
            .collect();
        let projects = self
            .recent_projects()
            .into_iter()
            .map(|p| Item {
                label: name_of(&p),
                detail: p
                    .parent()
                    .map(crate::view::home_relative)
                    .unwrap_or_default(),
                target: Target::Folder(p),
            })
            .collect();
        let files = self
            .recent
            .iter()
            .take(FILES)
            .map(|p| Item {
                label: name_of(p),
                detail: p
                    .parent()
                    .map(crate::view::home_relative)
                    .unwrap_or_default(),
                target: Target::File(p.clone()),
            })
            .collect();
        let mut groups = vec![
            ("Start", actions),
            ("Recent projects", projects),
            ("Recent files", files),
        ];
        groups.retain(|(_, items): &(_, Vec<Item>)| !items.is_empty());
        groups
    }

    /// Arrow keys move over the rows, Enter runs the selected one. Anything
    /// else is for the buffer. True when the key was used.
    pub(crate) fn start_key(&mut self, key: &skink_config::KeySpec) -> bool {
        use skink_config::Key;
        if key.ctrl || key.alt || key.shift || !self.on_start_screen() {
            return false;
        }
        let n: usize = self.start_groups().iter().map(|(_, i)| i.len()).sum();
        self.start.selected = match (key.key, self.start.selected) {
            (Key::Down, Selected::None) => Selected::Row(0),
            (Key::Down, Selected::Row(i)) => Selected::Row((i + 1) % n),
            (Key::Up, Selected::None) => Selected::Row(n - 1),
            (Key::Up, Selected::Row(i)) => Selected::Row((i + n - 1) % n),
            (Key::Enter, Selected::Row(i)) => {
                self.start_run(i);
                return true;
            }
            (Key::Escape, Selected::Row(_)) => Selected::None,
            _ => {
                self.start.selected = Selected::None;
                return false;
            }
        };
        true
    }

    /// A left press on a row. True when it was one.
    pub(crate) fn start_click(&mut self, col: u16, row: u16) -> bool {
        if !self.on_start_screen() {
            return false;
        }
        let hit = self
            .start
            .hits
            .iter()
            .find(|(y, x0, x1, _)| *y == row && (*x0..*x1).contains(&col))
            .map(|h| h.3);
        if let Some(i) = hit {
            self.start_run(i);
        }
        hit.is_some()
    }

    fn start_run(&mut self, i: usize) {
        self.start.selected = Selected::None;
        let target = self
            .start_groups()
            .into_iter()
            .flat_map(|(_, items)| items)
            .nth(i)
            .map(|item| item.target);
        match target {
            Some(Target::Run(run)) => self.run_menu_entry(run),
            Some(Target::File(p)) => self.open_path(&p),
            Some(Target::Folder(p)) => self.open_folder(&p),
            None => {}
        }
    }

    pub(crate) fn render_start(&mut self, frame: &mut Frame, area: Rect, gutter: usize) {
        self.start.hits.clear();
        if !self.on_start_screen() || area.height < 6 || area.width < 40 {
            return;
        }
        let t = self.theme;
        let dim = Style::new().fg(t.c(t.comment));
        let groups = self.start_groups();
        let label_w = groups
            .iter()
            .flat_map(|(_, items)| items)
            .map(|i| i.label.width())
            .max()
            .unwrap_or(10)
            .clamp(21, 32);
        let x = area.x + gutter as u16 + 2;
        let w = area.right().saturating_sub(x);
        // Below the buffer's one line, where the cursor is.
        let mut y = area.y + 2;
        let mut n = 0;
        for (head, items) in groups {
            // A heading with no room for a row under it is left out.
            if y + 1 >= area.bottom() {
                return;
            }
            let line = |y| Rect::new(x, y, w, 1);
            frame.render_widget(
                Paragraph::new(Line::styled(
                    head,
                    Style::new().fg(t.c(t.fg_dim)).add_modifier(Modifier::BOLD),
                )),
                line(y),
            );
            y += 1;
            for item in items {
                if y >= area.bottom() {
                    return;
                }
                let on = matches!(self.overlay, Overlay::None)
                    && self.start.selected == Selected::Row(n);
                let style = match on {
                    true => Style::new().fg(t.c(t.fg)).bg(t.c(t.bg_sel)),
                    false => Style::new().fg(t.c(t.blue)),
                };
                let label = crate::view::truncate(&item.label, label_w);
                let pad = " ".repeat(label_w - label.width());
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(format!("{label}{pad}"), style),
                        Span::styled(format!("  {}", item.detail), dim),
                    ])),
                    line(y),
                );
                let end = x + (label_w + 2 + item.detail.width()) as u16;
                self.start.hits.push((y, x, end.min(area.right()), n));
                n += 1;
                y += 1;
            }
            y += 1;
        }
    }
}
