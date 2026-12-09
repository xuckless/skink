//! `:packages`, the Plugins page: a store over the window. What is
//! installed, what this project could use, and everything in the index,
//! searchable; each card has its Install (or Update) button, and the
//! details beside the list have Update, Turn off and Remove. Every action is
//! one key too.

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
    widgets::{Block, Clear, Paragraph},
};
use std::sync::mpsc::channel;
use unicode_width::UnicodeWidthStr;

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
    /// `owner/repo`, or where an installed package came from.
    pub repo: String,
    /// File extensions it is for.
    pub files: Vec<String>,
    /// A newer version in the index (installed packages).
    pub newer: Option<String>,
}

/// A button of the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    Install,
    Update,
    Toggle,
    Remove,
}

/// What a click at a spot does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Row(usize),
    Act(usize, Act),
}

/// A line of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Heading(&'static str),
    Gap,
    Name(usize),
    About(usize),
}

impl Row {
    /// The buttons for this row: the first is the card's.
    fn acts(&self) -> Vec<(Act, &'static str)> {
        if self.busy.is_some() {
            return Vec::new();
        }
        match &self.place {
            Place::Installed(state) => {
                let mut v = Vec::new();
                if self.newer.is_some() {
                    v.push((Act::Update, "Update"));
                }
                match state {
                    PkgState::Installed => v.push((Act::Toggle, "Turn off")),
                    PkgState::Disabled => v.push((Act::Toggle, "Turn on")),
                    PkgState::Broken(_) => {}
                }
                v.push((Act::Remove, "Remove"));
                v
            }
            Place::Recommended(_) | Place::Available => vec![(Act::Install, "Install")],
        }
    }
}

pub struct Catalog {
    rows: Vec<Row>,
    filter: String,
    /// Rows that match the filter.
    shown: Vec<usize>,
    selected: usize,
    top: usize,
    area: Rect,
    /// Clickable spots from the last frame.
    hits: Vec<(Rect, Hit)>,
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

    /// Lines of the list: headings and two lines per plugin.
    fn layout(&self) -> Vec<Item> {
        let mut out = Vec::new();
        let mut heading = "";
        for (i, &r) in self.shown.iter().enumerate() {
            let h = self.rows[r].place.heading();
            if h != heading {
                if !out.is_empty() {
                    out.push(Item::Gap);
                }
                out.push(Item::Heading(h));
                heading = h;
            }
            out.push(Item::Name(i));
            out.push(Item::About(i));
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
                version: p.version.clone(),
                newer: e
                    .filter(|e| !e.version.is_empty() && e.version != p.version)
                    .map(|e| e.version.clone()),
                repo: e.map_or_else(|| p.source.clone(), |e| e.repo.clone()),
                files: e.map(|e| e.extensions.clone()).unwrap_or_default(),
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
                newer: None,
                repo: e.repo.clone(),
                files: e.extensions.clone(),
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
        let page = (c.area.height.saturating_sub(5) as isize / 2).max(1);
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
        let pos = Position::new(m.column, m.row);
        match m.kind {
            MouseEventKind::ScrollUp => c.step(-3),
            MouseEventKind::ScrollDown => c.step(3),
            MouseEventKind::Down(MouseButton::Left) => {
                match c.hits.iter().find(|(r, _)| r.contains(pos)).map(|h| h.1) {
                    Some(Hit::Row(i)) => c.selected = i,
                    Some(Hit::Act(i, act)) => {
                        c.selected = i;
                        self.catalog_act(act);
                    }
                    None => {}
                }
            }
            _ => {}
        }
    }

    fn catalog_act(&mut self, act: Act) {
        match act {
            Act::Install | Act::Update => self.catalog_install(),
            Act::Toggle => self.catalog_toggle(),
            Act::Remove => self.catalog_remove(),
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
            Index::Loading => "loading the index… ".to_owned(),
            Index::Failed(e) => format!("no index, built-in list only: {e} "),
            Index::NotAsked | Index::Loaded(_) => String::new(),
        };
        let Overlay::Packages(c) = &mut self.overlay else {
            return;
        };
        if area.width < 20 || area.height < 6 {
            return;
        }
        c.area = area;
        c.hits.clear();
        frame.render_widget(Clear, area);
        let bg = Style::new().bg(t.c(t.bg_popup)).fg(t.c(t.fg));
        frame.render_widget(Block::new().style(bg), area);
        let dim = Style::new().fg(t.c(t.comment));
        let line_in = |r: Rect, y: u16| Rect { y, height: 1, ..r };
        let button = |selected: bool| match selected {
            true => Style::new()
                .bg(t.c(t.blue))
                .fg(t.c(t.bg_dark))
                .add_modifier(Modifier::BOLD),
            false => Style::new().bg(t.c(t.bg_sel)).fg(t.c(t.blue)),
        };
        // The search line.
        let (text, style) = match c.filter.as_str() {
            "" => ("type to search plugins", dim),
            f => (f, Style::new().fg(t.c(t.fg))),
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(" \u{2315} ", Style::new().fg(t.c(t.blue))),
                Span::styled(text.to_owned(), style),
                Span::styled(format!("   {} of {}", c.shown.len(), c.rows.len()), dim),
            ])),
            line_in(area, area.y),
        );
        if !index_note.is_empty() {
            frame.render_widget(
                Paragraph::new(Line::styled(index_note, dim).right_aligned()),
                line_in(area, area.y),
            );
        }
        let hint = match c.current().map(|r| &r.place) {
            Some(Place::Installed(_)) => {
                "Enter update · Del remove · Ctrl-D turn off or on · Ctrl-U update all · Esc close"
            }
            Some(_) => "Click Install or press Enter · Esc close",
            None => "Esc clears the search",
        };
        frame.render_widget(
            Paragraph::new(Line::styled(
                crate::view::truncate(&format!(" {hint}"), area.width as usize),
                dim,
            )),
            line_in(area, area.bottom() - 1),
        );
        let body = Rect {
            y: area.y + 2,
            height: area.height.saturating_sub(3),
            ..area
        };
        // The list, and the details beside it when there is room.
        let list_w = match body.width >= 80 {
            true => (body.width * 2 / 5).clamp(36, 64),
            false => body.width,
        };
        let list = Rect {
            width: list_w,
            ..body
        };
        let lines = c.layout();
        let h = list.height as usize;
        if let Some(at) = lines.iter().position(|l| *l == Item::Name(c.selected)) {
            // With its heading, when it is the first under one.
            let from = at.saturating_sub(usize::from(
                at > 0 && matches!(lines[at - 1], Item::Heading(_)),
            ));
            c.top = c.top.min(from).max((at + 2).saturating_sub(h));
        }
        c.top = c.top.min(lines.len().saturating_sub(h));
        for (n, l) in lines.iter().enumerate().skip(c.top).take(h) {
            let y = list.y + (n - c.top) as u16;
            let row_rect = line_in(list, y);
            let (i, first) = match *l {
                Item::Gap => continue,
                Item::Heading(head) => {
                    frame.render_widget(
                        Paragraph::new(Line::styled(
                            format!(" {head}"),
                            Style::new().fg(t.c(t.purple)).add_modifier(Modifier::BOLD),
                        )),
                        row_rect,
                    );
                    continue;
                }
                Item::Name(i) => (i, true),
                Item::About(i) => (i, false),
            };
            let r = &c.rows[c.shown[i]];
            let selected = i == c.selected;
            let row_bg = Style::new().bg(t.c(if selected { t.bg_sel } else { t.bg_popup }));
            frame.render_widget(Block::new().style(row_bg), row_rect);
            c.hits.push((row_rect, Hit::Row(i)));
            let w = list.width as usize;
            if !first {
                frame.render_widget(
                    Paragraph::new(Line::styled(
                        crate::view::truncate(&format!("   {}", r.about), w.saturating_sub(1)),
                        dim,
                    )),
                    row_rect,
                );
                continue;
            }
            // Name line: name, version, a mark, and the card's button.
            let (mark, mark_c) = match (&r.busy, &r.place) {
                (Some(step), _) => (format!("{step}…"), t.yellow),
                (None, Place::Installed(PkgState::Disabled)) => ("off".into(), t.comment),
                (None, Place::Installed(PkgState::Broken(_))) => ("broken".into(), t.red),
                (None, Place::Installed(_)) if r.newer.is_some() => ("update".into(), t.yellow),
                (None, Place::Installed(_)) => ("\u{2713}".into(), t.green),
                (None, Place::Recommended(_)) => ("suggested".into(), t.green),
                (None, _) if !r.verified => ("unverified".into(), t.orange),
                (None, _) => (String::new(), t.comment),
            };
            let card_act = r
                .acts()
                .into_iter()
                .find(|(a, _)| matches!(a, Act::Install | Act::Update));
            let btn = card_act
                .map(|(_, label)| format!(" {label} "))
                .unwrap_or_default();
            let head = format!(" {} {}  ", if selected { "▸" } else { " " }, r.name);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(
                        head.clone(),
                        Style::new()
                            .fg(t.c(if selected { t.blue } else { t.fg }))
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!("{}  ", r.version), Style::new().fg(t.c(t.cyan))),
                    Span::styled(mark, Style::new().fg(t.c(mark_c))),
                ])),
                row_rect,
            );
            if let Some((act, _)) = card_act {
                let bw = btn.width() as u16;
                let b = Rect {
                    x: list.right().saturating_sub(bw + 1),
                    width: bw,
                    ..row_rect
                };
                if b.x > list.x + head.width() as u16 {
                    frame.render_widget(Paragraph::new(btn).style(button(selected)), b);
                    c.hits.insert(0, (b, Hit::Act(i, act)));
                }
            }
        }
        if list_w == body.width {
            return;
        }
        // The details of the selected plugin.
        let rule = Rect {
            x: list.right(),
            width: 1,
            ..body
        };
        frame.render_widget(
            Paragraph::new(vec![Line::raw("\u{2502}"); rule.height as usize])
                .style(Style::new().fg(t.c(t.guide))),
            rule,
        );
        let d = Rect {
            x: rule.right() + 2,
            width: body.right().saturating_sub(rule.right() + 3),
            ..body
        };
        let Some(i) = c.shown.get(c.selected).copied() else {
            return;
        };
        let sel = c.selected;
        let r = &c.rows[i];
        let mut y = d.y;
        let put = |frame: &mut Frame, line: Line, y: &mut u16| {
            if *y < d.bottom() {
                frame.render_widget(Paragraph::new(line), line_in(d, *y));
            }
            *y += 1;
        };
        put(
            frame,
            Line::from(vec![
                Span::styled(
                    r.name.clone(),
                    Style::new().fg(t.c(t.blue)).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("  {}", r.version), Style::new().fg(t.c(t.cyan))),
                Span::styled(
                    r.newer
                        .as_ref()
                        .map(|v| format!("  ({v} available)"))
                        .unwrap_or_default(),
                    Style::new().fg(t.c(t.yellow)),
                ),
            ]),
            &mut y,
        );
        let trust = match r.verified {
            true => Span::styled("verified", Style::new().fg(t.c(t.green))),
            false => Span::styled("unverified", Style::new().fg(t.c(t.orange))),
        };
        put(
            frame,
            Line::from(vec![trust, Span::styled(format!(" · {}", r.repo), dim)]),
            &mut y,
        );
        y += 1;
        let about_h = 4.min(d.bottom().saturating_sub(y));
        frame.render_widget(
            Paragraph::new(r.about.clone()).wrap(ratatui::widgets::Wrap { trim: true }),
            Rect {
                y,
                height: about_h,
                ..d
            },
        );
        y += about_h + 1;
        if !r.files.is_empty() {
            let files: Vec<String> = r.files.iter().map(|e| format!(".{e}")).collect();
            put(
                frame,
                Line::from(vec![Span::styled("For  ", dim), Span::raw(files.join(" "))]),
                &mut y,
            );
        }
        let (state, state_c) = match (&r.busy, &r.place) {
            (Some(step), _) => (format!("{step}…"), t.yellow),
            (None, Place::Installed(PkgState::Installed)) => ("Installed and on".into(), t.green),
            (None, Place::Installed(PkgState::Disabled)) => {
                ("Installed, turned off".into(), t.comment)
            }
            (None, Place::Installed(PkgState::Broken(why))) => (format!("Broken: {why}"), t.red),
            (None, Place::Recommended(why)) => (format!("This project has {why}"), t.green),
            (None, Place::Available) => ("Not installed".into(), t.comment),
        };
        put(
            frame,
            Line::from(vec![
                Span::styled("Now  ", dim),
                Span::styled(state, Style::new().fg(t.c(state_c))),
            ]),
            &mut y,
        );
        y += 1;
        let mut x = d.x;
        if y < d.bottom() {
            for (n, (act, label)) in r.acts().into_iter().enumerate() {
                let text = format!(" {label} ");
                let w = text.width() as u16;
                if x + w > d.right() {
                    break;
                }
                let b = Rect {
                    x,
                    y,
                    width: w,
                    height: 1,
                };
                let style = match act {
                    Act::Remove => Style::new().bg(t.c(t.bg_sel)).fg(t.c(t.red)),
                    _ => button(n == 0),
                };
                frame.render_widget(Paragraph::new(text).style(style), b);
                c.hits.insert(0, (b, Hit::Act(sel, act)));
                x += w + 2;
            }
        }
    }
}
