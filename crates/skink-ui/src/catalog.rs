//! `:packages`: the package catalog over the window. What is installed, what
//! this project could use, and everything in the index, searchable, with
//! install, update, turn off and remove on one key each.

use crate::nav::Level;
use crate::packages::{self, Entry, PkgState, Spec};
use crate::pkgui::{AfterPlan, Index, Work};
use crate::{App, Overlay};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind},
    layout::{Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph},
};
use std::sync::mpsc::channel;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Installed(PkgState),
    /// Not installed, and this project has files for it (which).
    Recommended(String),
    Available,
}

impl Place {
    fn heading(&self) -> &'static str {
        match self {
            Place::Installed(_) => "Installed",
            Place::Recommended(_) => "For this project",
            Place::Available => "Available",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub version: String,
    pub about: String,
    pub place: Place,
    /// What Enter installs (for an installed package: where it came from).
    pub spec: Result<Spec, String>,
    pub verified: bool,
    /// The step of a running install.
    pub busy: Option<String>,
}

pub struct Catalog {
    rows: Vec<Row>,
    filter: String,
    /// Rows that match the filter.
    shown: Vec<usize>,
    selected: usize,
    top: usize,
    area: Rect,
    /// Drawn rows (y, index in `shown`).
    hits: Vec<(u16, usize)>,
}

impl Catalog {
    fn new(rows: Vec<Row>) -> Self {
        let mut c = Catalog {
            rows,
            filter: String::new(),
            shown: Vec::new(),
            selected: 0,
            top: 0,
            area: Rect::default(),
            hits: Vec::new(),
        };
        c.refilter();
        c
    }

    fn refilter(&mut self) {
        let words: Vec<String> = self
            .filter
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        self.shown = (0..self.rows.len())
            .filter(|&i| {
                let r = &self.rows[i];
                let hay = format!("{} {} {}", r.name, r.about, r.place.heading()).to_lowercase();
                words.iter().all(|w| hay.contains(w.as_str()))
            })
            .collect();
        self.selected = self.selected.min(self.shown.len().saturating_sub(1));
    }

    fn current(&self) -> Option<&Row> {
        self.shown.get(self.selected).map(|&i| &self.rows[i])
    }

    /// New data: the selection stays on its package.
    fn set_rows(&mut self, rows: Vec<Row>) {
        let name = self.current().map(|r| r.name.clone());
        self.rows = rows;
        self.refilter();
        if let Some(i) = self
            .shown
            .iter()
            .position(|&i| Some(&self.rows[i].name) == name.as_ref())
        {
            self.selected = i;
        }
    }

    fn step(&mut self, by: isize) {
        let last = self.shown.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(by).min(last);
    }

    /// Lines of the list: a heading, or row `shown[i]`.
    fn layout(&self) -> Vec<Result<usize, &'static str>> {
        let mut out = Vec::new();
        let mut heading = "";
        for (i, &r) in self.shown.iter().enumerate() {
            let h = self.rows[r].place.heading();
            if h != heading {
                if !out.is_empty() {
                    out.push(Err(""));
                }
                out.push(Err(h));
                heading = h;
            }
            out.push(Ok(i));
        }
        out
    }
}

impl App {
    /// `:packages`
    pub(crate) fn open_catalog(&mut self) {
        if matches!(self.pkgs.index, Index::NotAsked | Index::Failed(_))
            && let Some(store) = self.pkg_store()
        {
            let (tx, rx) = channel();
            let wake = self.wake.clone();
            std::thread::spawn(move || {
                let _ = tx.send(store.index());
                if let Some(w) = wake {
                    w();
                }
            });
            self.pkgs.work.push(Work::Index(rx));
            self.pkgs.index = Index::Loading;
        }
        let root = self.project_root();
        if crate::project_root_of(&root).is_some() {
            self.plan_packages(root, AfterPlan::Recommend);
        }
        let rows = self.catalog_rows();
        self.set_overlay(Overlay::Packages(Box::new(Catalog::new(rows))));
    }

    /// Installs, the index or the project's list changed.
    pub(crate) fn refresh_catalog(&mut self) {
        if !matches!(self.overlay, Overlay::Packages(_)) {
            return;
        }
        let rows = self.catalog_rows();
        if let Overlay::Packages(c) = &mut self.overlay {
            c.set_rows(rows);
        }
    }

    fn catalog_rows(&self) -> Vec<Row> {
        let index: &[Entry] = match &self.pkgs.index {
            Index::Loaded(v) => v,
            Index::NotAsked | Index::Loading | Index::Failed(_) => &[],
        };
        // The built-in list first: its names are the verified ones.
        let mut entries: Vec<&Entry> = packages::verified().iter().collect();
        for e in index {
            match entries.iter_mut().find(|x| x.name == e.name) {
                // The index knows the newest version and description.
                Some(x) if x.repo == e.repo => *x = e,
                Some(_) => {}
                None => entries.push(e),
            }
        }
        let busy = |spec: &str| {
            self.pkgs.work.iter().find_map(|w| match w {
                Work::Install { label, at, .. } if label == spec => Some(at.clone()),
                _ => None,
            })
        };
        let mut rows = Vec::new();
        for p in &self.pkgs.installed {
            let e = entries.iter().find(|e| e.name == p.name);
            rows.push(Row {
                name: p.name.clone(),
                version: match e {
                    Some(e) if !e.version.is_empty() && e.version != p.version => {
                        format!("{} ({} available)", p.version, e.version)
                    }
                    _ => p.version.clone(),
                },
                about: e.map_or_else(|| p.source.clone(), |e| e.description.clone()),
                place: Place::Installed(p.state.clone()),
                verified: e.is_some_and(|e| e.verified),
                busy: busy(&p.source),
                spec: Spec::parse(&p.source),
            });
        }
        let mut rest = Vec::new();
        for e in entries {
            if self.pkgs.installed.iter().any(|p| p.name == e.name) {
                continue;
            }
            let verified = e.verified || packages::verified().iter().any(|v| v.name == e.name);
            let spec = match verified {
                true => Spec::Name(e.name.clone()),
                false => e.spec(),
            };
            let label = spec.to_string();
            let why = self
                .pkgs
                .recommended
                .iter()
                .find(|(s, _)| *s == spec)
                .map(|(_, w)| w.clone());
            rest.push(Row {
                name: e.name.clone(),
                version: e.version.clone(),
                about: e.description.clone(),
                place: why.map_or(Place::Available, Place::Recommended),
                verified,
                busy: busy(&label),
                spec: Ok(spec),
            });
        }
        rest.sort_by(|a, b| {
            let key = |r: &Row| (r.place == Place::Available, !r.verified, r.name.clone());
            key(a).cmp(&key(b))
        });
        rows.extend(rest);
        rows
    }

    pub(crate) fn catalog_paste(&mut self, s: &str) {
        if let Overlay::Packages(c) = &mut self.overlay {
            c.filter.extend(s.chars().filter(|c| !c.is_control()));
            c.refilter();
        }
    }

    pub(crate) fn catalog_key(&mut self, ev: KeyEvent) {
        let Overlay::Packages(c) = &mut self.overlay else {
            return;
        };
        let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
        let page = (c.area.height.saturating_sub(5) as isize).max(1);
        match ev.code {
            KeyCode::Esc if !c.filter.is_empty() => {
                c.filter.clear();
                c.refilter();
            }
            KeyCode::Esc => self.set_overlay(Overlay::None),
            KeyCode::Up => c.step(-1),
            KeyCode::Down => c.step(1),
            KeyCode::PageUp => c.step(-page),
            KeyCode::PageDown => c.step(page),
            KeyCode::Home => c.selected = 0,
            KeyCode::End => c.step(isize::MAX),
            KeyCode::Enter => self.catalog_install(),
            KeyCode::Delete => self.catalog_remove(),
            KeyCode::Char('d') if ctrl => self.catalog_toggle(),
            KeyCode::Char('u') if ctrl => self.catalog_update_all(),
            KeyCode::Backspace => {
                c.filter.pop();
                c.refilter();
            }
            KeyCode::Char(ch) if !ctrl => {
                c.filter.push(ch);
                c.refilter();
            }
            _ => {}
        }
    }

    pub(crate) fn catalog_mouse(&mut self, m: MouseEvent) {
        let Overlay::Packages(c) = &mut self.overlay else {
            return;
        };
        match m.kind {
            MouseEventKind::ScrollUp => c.step(-3),
            MouseEventKind::ScrollDown => c.step(3),
            MouseEventKind::Down(MouseButton::Left)
                if c.area.contains(Position::new(m.column, m.row)) =>
            {
                match c.hits.iter().find(|(y, _)| *y == m.row).map(|h| h.1) {
                    Some(i) if i == c.selected => self.catalog_install(),
                    Some(i) => c.selected = i,
                    None => {}
                }
            }
            _ => {}
        }
    }

    fn catalog_row(&self) -> Option<Row> {
        match &self.overlay {
            Overlay::Packages(c) => c.current().cloned(),
            _ => None,
        }
    }

    /// Enter: install, or update what is installed.
    fn catalog_install(&mut self) {
        let Some(r) = self.catalog_row().filter(|r| r.busy.is_none()) else {
            return;
        };
        match r.spec {
            Ok(s) => self.start_install(vec![s]),
            Err(e) => self.doc.editor.message = Some(e),
        }
        self.refresh_catalog();
    }

    fn catalog_update_all(&mut self) {
        let specs: Vec<Spec> = self
            .catalog_rows()
            .into_iter()
            .filter(|r| matches!(r.place, Place::Installed(_)) && r.busy.is_none())
            .filter_map(|r| r.spec.ok())
            .collect();
        self.start_install(specs);
        self.refresh_catalog();
    }

    fn catalog_remove(&mut self) {
        match self.catalog_row() {
            Some(r) if matches!(r.place, Place::Installed(_)) => self.uninstall_cmd(&r.name),
            _ => self.doc.editor.message = Some("Not installed".into()),
        }
    }

    fn catalog_toggle(&mut self) {
        let Some(r) = self.catalog_row() else { return };
        let verb = match r.place {
            Place::Installed(PkgState::Installed) => "disable",
            Place::Installed(PkgState::Disabled) => "enable",
            Place::Installed(PkgState::Broken(why)) => {
                return self.toast(Level::Error, format!("{} is broken: {why}", r.name));
            }
            Place::Recommended(_) | Place::Available => return,
        };
        self.packages_cmd(&[verb, &r.name]);
    }

    pub(crate) fn render_catalog(&mut self, frame: &mut Frame, area: Rect) {
        let t = self.theme;
        let index_note = match &self.pkgs.index {
            Index::Loading => " loading the index… ".to_owned(),
            Index::Failed(e) => format!(" no index, built-in list only: {e} "),
            Index::NotAsked | Index::Loaded(_) => String::new(),
        };
        let Overlay::Packages(c) = &mut self.overlay else {
            return;
        };
        if area.width < 20 || area.height < 6 {
            return;
        }
        c.area = area;
        frame.render_widget(Clear, area);
        let dim = Style::new().fg(t.c(t.comment));
        let block = Block::new()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(t.c(t.blue)))
            .style(Style::new().bg(t.c(t.bg_popup)).fg(t.c(t.fg)))
            .title(Span::styled(
                " Packages ",
                Style::new().fg(t.c(t.blue)).add_modifier(Modifier::BOLD),
            ))
            .title(
                Line::styled(
                    crate::view::truncate(&index_note, area.width.saturating_sub(14) as usize),
                    dim,
                )
                .right_aligned(),
            );
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let w = inner.width as usize;
        let line_at = |y: u16| Rect {
            y,
            height: 1,
            ..inner
        };
        let (text, style) = match c.filter.as_str() {
            "" => ("type to search", dim),
            f => (f, Style::new().fg(t.c(t.fg))),
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(" Search ", Style::new().fg(t.c(t.blue))),
                Span::styled(text.to_owned(), style),
                Span::styled(format!("   {} of {}", c.shown.len(), c.rows.len()), dim),
            ])),
            line_at(inner.y),
        );
        let hint = match c.current().map(|r| &r.place) {
            Some(Place::Installed(_)) => {
                "Enter update · Del remove · Ctrl-D turn off or on · Ctrl-U update all · Esc close"
            }
            Some(_) => "Enter install · Esc close",
            None => "Esc clears the search",
        };
        frame.render_widget(
            Paragraph::new(Line::styled(
                crate::view::truncate(&format!(" {hint}"), w),
                dim,
            )),
            line_at(inner.bottom() - 1),
        );
        let list = Rect {
            y: inner.y + 2,
            height: inner.height.saturating_sub(3),
            ..inner
        };
        let lines = c.layout();
        let h = list.height as usize;
        if let Some(at) = lines.iter().position(|l| *l == Ok(c.selected)) {
            // With its heading, when it is the first under one.
            let from = at.saturating_sub(usize::from(at > 0 && lines[at - 1].is_err()));
            c.top = c.top.min(from).max((at + 1).saturating_sub(h));
        }
        c.top = c.top.min(lines.len().saturating_sub(h));
        c.hits.clear();
        let name_w = c
            .shown
            .iter()
            .map(|&i| c.rows[i].name.chars().count())
            .max()
            .unwrap_or(8)
            .clamp(8, 24);
        for (n, l) in lines.iter().enumerate().skip(c.top).take(h) {
            let y = list.y + (n - c.top) as u16;
            let i = match l {
                Ok(i) => *i,
                Err(head) => {
                    frame.render_widget(
                        Paragraph::new(Line::styled(
                            format!(" {head}"),
                            Style::new().fg(t.c(t.purple)).add_modifier(Modifier::BOLD),
                        )),
                        line_at(y),
                    );
                    continue;
                }
            };
            c.hits.push((y, i));
            let r = &c.rows[c.shown[i]];
            let selected = i == c.selected;
            let (note, note_c) = match (&r.busy, &r.place) {
                (Some(step), _) => (format!("{step}…"), t.yellow),
                (None, Place::Installed(PkgState::Disabled)) => ("off".into(), t.comment),
                (None, Place::Installed(PkgState::Broken(why))) => {
                    (format!("broken: {why}"), t.red)
                }
                (None, Place::Recommended(why)) => (why.clone(), t.green),
                (None, _) if !r.verified => ("unverified".into(), t.orange),
                (None, _) => (String::new(), t.comment),
            };
            let mut spans = vec![
                Span::styled(
                    format!("{} {:<name_w$}  ", if selected { "▸" } else { " " }, r.name),
                    Style::new().fg(t.c(if selected { t.blue } else { t.fg })),
                ),
                Span::styled(format!("{:<9} ", r.version), Style::new().fg(t.c(t.cyan))),
            ];
            if !note.is_empty() {
                spans.push(Span::styled(
                    format!("{note}  "),
                    Style::new().fg(t.c(note_c)),
                ));
            }
            spans.push(Span::styled(r.about.clone(), dim));
            let bg = t.c(if selected { t.bg_sel } else { t.bg_popup });
            frame.render_widget(
                Paragraph::new(Line::from(spans)).style(Style::new().bg(bg)),
                line_at(y),
            );
        }
    }
}
