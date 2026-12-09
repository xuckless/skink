//! All drawing: tab bar, file tree, editor, popups, terminal tab, status line.
//! Layout and look follow a Tokyo-Night-style editor: rounded pills, powerline
//! separators and Nerd Font icons (with an ASCII fallback).
//!
//! Rendering only *reads* app state, apart from layout bookkeeping that the
//! next input event needs (areas, tab hit boxes, horizontal scroll) and the
//! lazily updated syntax tree.

use crate::context::Spot;
use crate::inline::{self, Inline};
use crate::tabs::{Crumb, Pin};
use crate::{
    App, Areas, Focus, Overlay, SidebarView, Tab, TabHit, icons, lsp, picker, prompt::PromptKind,
    termview,
};
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph},
};
use skink_core::{Backend, Cursor};
use skink_lsp::{DiagnosticTag, Severity};
use std::{collections::HashMap, path::Path};
use unicode_width::UnicodeWidthStr;

type Rgb = (u8, u8, u8);

/// Diagnostics of the live document, gathered once per frame.
#[derive(Default)]
pub(crate) struct Diags {
    /// Worst severity per 0-based line.
    lines: HashMap<usize, Severity>,
    /// Underlined stretches per line (char columns), the worst last.
    marks: HashMap<usize, Vec<DiagMark>>,
    errors: usize,
    warnings: usize,
    /// The most severe diagnostic on the cursor line.
    here: Option<(Severity, String)>,
}

impl Diags {
    pub(crate) fn severities(&self) -> impl Iterator<Item = (&usize, &Severity)> {
        self.lines.iter()
    }
}

struct TabLabel {
    icon: String,
    title: String,
    marker: Option<(&'static str, Rgb)>,
    is_term: bool,
}

impl App {
    fn st(&self, fg: Rgb) -> Style {
        Style::new().fg(self.theme.c(fg))
    }

    fn pill(&self, text: &str, fg: Rgb, bg: Rgb, bar: Rgb) -> Vec<Span<'static>> {
        let t = &self.theme;
        let edge = Style::new().fg(t.c(bg)).bg(t.c(bar));
        vec![
            Span::styled(self.icons.pill_left(), edge),
            Span::styled(
                format!(" {text} "),
                Style::new()
                    .fg(t.c(fg))
                    .bg(t.c(bg))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(self.icons.pill_right(), edge),
        ]
    }

    pub(crate) fn gutter_width(&self) -> usize {
        // Rendered Markdown (previews, help) reads like a page: a margin,
        // no line numbers or signs.
        if self.rendered_preview().is_some() {
            return 2;
        }
        self.doc.editor.buffer.len_lines().to_string().len() + 2
    }

    pub fn render(&mut self, frame: &mut Frame) {
        self.render_frame(frame);
        crate::text::show_controls(frame.buffer_mut());
    }

    fn render_frame(&mut self, frame: &mut Frame) {
        self.clear_git_buttons();
        let full = frame.area();
        let t = self.theme;
        frame.render_widget(
            Block::new().style(Style::new().bg(t.c(t.bg)).fg(t.c(t.fg))),
            full,
        );

        let zoomed = self.view_mode == crate::zoom::ViewMode::Zoomed;
        // Zoomed: only the main area; the status line comes back while a
        // prompt or a message needs it.
        let status_h = u16::from(
            !zoomed || !matches!(self.overlay, Overlay::None) || self.doc.editor.message.is_some(),
        );
        // A file for another tool (git, Ctrl-G in an AI TUI) gets a hint
        // line with the keys that finish or cancel it.
        let hint = (!self.active_is_term()).then(|| self.lean_hint()).flatten();
        let hints = match zoomed {
            true => 0,
            false => self.hint_rows(full.height),
        };
        let [menu_bar, top, body, status, hint_area] = Layout::vertical([
            Constraint::Length(u16::from(self.settings.menubar && !zoomed)),
            Constraint::Length(u16::from(!zoomed)),
            Constraint::Min(1),
            Constraint::Length(status_h),
            Constraint::Length(if hint.is_some() { 1 } else { hints }),
        ])
        .areas(full);
        if let Some(h) = &hint {
            let style = Style::new().fg(t.c(t.comment)).bg(t.c(t.bg_hl));
            frame.render_widget(
                ratatui::widgets::Paragraph::new(h.as_str()).style(style),
                hint_area,
            );
        } else if hint_area.height > 0 {
            let line = self.hint_line(hint_area.width);
            frame.render_widget(
                Paragraph::new(line).style(Style::new().bg(t.c(t.bg_dark))),
                hint_area,
            );
        }
        let wants_tree = matches!(
            self.sidebar_view(),
            Some(SidebarView::Shown | SidebarView::Focused)
        );
        let show_tree = wants_tree && !zoomed && body.width >= crate::sidebar::HIDE_BELOW;
        if wants_tree && !show_tree {
            // Not drawn (narrow window, zoomed): keys must not go to an
            // invisible tree.
            self.focus_main();
        }
        let (tree, main) = if show_tree {
            let w = self
                .sidebar
                .as_ref()
                .map_or(22, |s| s.width.columns(body.width));
            let [a, b] =
                Layout::horizontal([Constraint::Length(w), Constraint::Min(1)]).areas(body);
            (a, b)
        } else {
            (Rect::default(), body)
        };
        // Split panes: the focused one is drawn below like the single view;
        // the others first, so the focused cursor is the one that shows.
        let (rects, dividers) = self.panes.layout(main);
        let layout = crate::splits::PaneLayout {
            area: main,
            rects,
            dividers,
        };
        let main = layout
            .rects
            .iter()
            .find(|r| r.id == self.panes.focused())
            .map_or(main, |r| r.content);
        self.areas = Areas {
            menu: menu_bar,
            top,
            pages: Rect::default(),
            tree,
            main,
            status,
        };
        self.crumb_hits.clear();
        self.extras = crate::screen::Extras::default();
        self.refresh_preview(main.width, main.height);

        // Size and snapshot the active terminal first: its title feeds the
        // tab bar drawn below.
        if let Some(pane) = self.active_term() {
            if pane.term.size() != (main.height, main.width) && main.height > 0 && main.width > 0 {
                let _ = pane.term.resize(main.height, main.width);
            }
            pane.term.snapshot_into(&mut pane.screen);
        }

        if top.height > 0 {
            self.render_tab_bar(frame, top);
        }
        if show_tree {
            self.render_tree(frame, tree);
        }
        if self.panes.is_split() {
            self.render_other_panes(frame, &layout);
        }
        self.pane_layout = layout;
        let mut anchor = None;
        if self.active_is_term() {
            self.render_terminal(frame, main);
            if status.height > 0 {
                self.render_term_status(frame, status);
            }
        } else if self.image_preview().is_some() {
            self.render_image(frame, main);
            if status.height > 0 {
                let diags = Diags::default();
                self.render_doc_status(frame, status, &diags, &[]);
            }
        } else {
            let diags = self.diagnostics();
            let cursor = if self.reviewing_here() {
                self.render_inline_review(frame, main);
                None
            } else {
                self.render_editor(frame, main, &diags)
            };
            if status.height > 0 {
                let crumbs = self.doc.scopes();
                self.render_doc_status(frame, status, &diags, &crumbs);
            }
            anchor = cursor;
            if let Some(c) = cursor {
                match &self.intel.popup {
                    crate::intel::Popup::Closed
                        if matches!(self.git.peek, crate::gitui::Peek::Open { .. }) =>
                    {
                        self.render_git_peek(frame, main, c)
                    }
                    crate::intel::Popup::Closed => self.render_diag_popup(frame, main, c, &diags),
                    _ => self.render_intel_popup(frame, main, c),
                }
            }
        }
        // Full-window screens cover the tree and the panes.
        let page = self.render_page_strip(frame, body);
        match self.overlay {
            Overlay::Settings(_) => self.render_settings_screen(frame, page),
            Overlay::Keys(_) => self.render_key_editor(frame, page),
            Overlay::Packages(_) => self.render_catalog(frame, page),
            _ => {}
        }
        self.render_toasts(frame);
        self.render_prompt(frame, status);
        self.render_picker(frame, full);
        self.render_ai(frame, main, anchor);
        self.render_menu(frame);
        self.render_context(frame);
        self.collect_extras(frame);
    }

    /// Lines with a match of the open find bar (small files only).
    fn find_match_lines(&self) -> Vec<usize> {
        let ed = &self.doc.editor;
        let Overlay::Prompt(p) = &self.overlay else {
            return Vec::new();
        };
        if !matches!(p.kind, PromptKind::Find { .. })
            || p.input.is_empty()
            || ed.buffer.len_bytes() > 2_000_000
        {
            return Vec::new();
        }
        let Ok(re) = ed.search_opts.compile(&p.input) else {
            return Vec::new();
        };
        let mut lines: Vec<usize> = ed
            .matches_in(&re, 0, ed.buffer.len_chars())
            .into_iter()
            .take(5_000)
            .map(|(a, _)| ed.buffer.char_to_line(a))
            .collect();
        lines.dedup();
        lines
    }

    /// Where each line's diagnostics are, for the underlines.
    fn diag_marks(&self, all: &[skink_lsp::Diagnostic]) -> HashMap<usize, Vec<DiagMark>> {
        let buf = &self.doc.editor.buffer;
        let mut out: HashMap<usize, Vec<_>> = HashMap::new();
        for d in all {
            let (a, b) = crate::intel::char_range(buf, d.range);
            // A long range (a whole unused block) is marked on its first line.
            let line = buf.char_to_line(a);
            let start = a - buf.line_to_char(line);
            let end = (b - buf.line_to_char(line)).min(buf.line_len(line));
            let mark = (start, end.max(start + 1), d.severity, d.tags.clone());
            out.entry(line).or_default().push(mark);
        }
        for marks in out.values_mut() {
            marks.sort_by_key(|m| std::cmp::Reverse(m.2 as u8));
        }
        out
    }

    pub(crate) fn diagnostics(&self) -> Diags {
        let Some(path) = &self.doc.canon else {
            return Diags::default();
        };
        let all = self.all_diags(path);
        let (lines, errors, warnings) = lsp::summarize(&all);
        let marks = self.diag_marks(&all);
        let cur = self.doc.editor.cursor.line;
        let here = all
            .iter()
            .filter(|d| d.range.start.line == cur)
            .min_by_key(|d| d.severity as u8)
            .map(|d| (d.severity, d.message.clone()));
        Diags {
            lines,
            marks,
            errors,
            warnings,
            here,
        }
    }

    // ---- tab bar -------------------------------------------------------------

    fn tab_label(&self, i: usize) -> TabLabel {
        let t = &self.theme;
        match &self.tabs[i] {
            Tab::Term(p) => TabLabel {
                icon: self.icons.terminal().to_owned(),
                title: p.title().to_owned(),
                marker: if p.exited() {
                    Some(("exited", t.red))
                } else if let Some(s) = skink_term::most_urgent(&p.status) {
                    match s.state {
                        skink_term::State::Blocked { .. } => Some(("waiting", t.yellow)),
                        skink_term::State::Error => Some(("failed", t.red)),
                        skink_term::State::Working { .. } => Some(("\u{2026}", t.blue)),
                        skink_term::State::Done => Some(("\u{2713}", t.green)),
                        skink_term::State::Idle => p.activity.then_some(("\u{2022}", t.green)),
                    }
                } else if p.activity {
                    Some(("\u{2022}", t.green))
                } else {
                    None
                },
                is_term: true,
            },
            Tab::Doc(_) => {
                let d = self.doc_at(i).expect("document tab");
                let icon = match (d.editor.buffer.path(), self.icons) {
                    (Some(p), icons::IconSet::Nerd) => self.icons.file(p).to_owned(),
                    (None, icons::IconSet::Nerd) => "\u{f15b}".to_owned(),
                    _ => String::new(),
                };
                TabLabel {
                    icon,
                    title: d.title(),
                    marker: match (d.editor.buffer.is_dirty(), d.pin) {
                        (true, _) => Some((self.icons.dirty(), t.yellow)),
                        (false, Pin::Pinned) if i != self.active => {
                            Some((self.icons.pin(), t.blue))
                        }
                        (false, _) => None,
                    },
                    is_term: false,
                }
            }
        }
    }

    /// Ghostty-style tab bar: equal-width tabs, the active one filled, a
    /// close button on it, and activity/unsaved markers.
    fn render_tab_bar(&mut self, frame: &mut Frame, area: Rect) {
        const MIN_W: u16 = 14;
        const MAX_W: u16 = 28;
        let t = self.theme;
        self.tab_hits.clear();
        let n = self.tabs.len();
        let fit = ((area.width / MIN_W) as usize).max(1);
        // Scroll so the active tab is always visible.
        let start = if n > fit {
            (self.active + 1).saturating_sub(fit)
        } else {
            0
        };
        let shown = (n - start).min(fit);
        let w = (area.width / shown as u16).clamp(MIN_W.min(area.width), MAX_W);
        let close_glyph = match self.icons {
            icons::IconSet::Nerd | icons::IconSet::Unicode => " \u{00d7}",
            icons::IconSet::Ascii => " x",
        };
        let mut spans: Vec<Span> = Vec::new();
        let mut x = area.x;
        for i in start..start + shown {
            let label = self.tab_label(i);
            let active = i == self.active;
            let accent = if label.is_term { t.green } else { t.blue };
            let (fg, bg) = if active {
                (t.bg_dark, accent)
            } else {
                (t.fg_dim, t.bg_dark)
            };
            let mut st = Style::new().fg(t.c(fg)).bg(t.c(bg));
            if active {
                st = st.add_modifier(Modifier::BOLD);
            }
            // [ icon title ........ marker close ]
            let pin = format!(" {}", self.icons.pin());
            let close = match self.doc_at(i).map(|d| d.pin) {
                Some(Pin::Pinned) if active => pin.as_str(),
                _ if active && n > 1 => close_glyph,
                _ => "",
            };
            let marker = label.marker.map(|(m, c)| (format!(" {m}"), c));
            let tail_w = marker.as_ref().map_or(0, |(m, _)| m.width()) + close.width();
            let head = if label.icon.is_empty() {
                format!(" {}", label.title)
            } else {
                format!(" {} {}", label.icon, label.title)
            };
            // A thin separator ends each inactive tab (none next to the
            // filled active tab), so a marker clearly belongs to its tab.
            let sep = !active && i + 1 != self.active && i + 1 < start + shown;
            let sep_w = if sep {
                1 + usize::from(marker.is_some())
            } else {
                0
            };
            let tail_w = tail_w + sep_w;
            let room = (w as usize).saturating_sub(tail_w + 1);
            let head = truncate(&head, room);
            let pad = (w as usize).saturating_sub(head.width() + tail_w);
            spans.push(Span::styled(head, st));
            spans.push(Span::styled(" ".repeat(pad), st));
            if let Some((m, c)) = marker {
                let ms = if active {
                    st
                } else {
                    Style::new().fg(t.c(c)).bg(t.c(bg))
                };
                spans.push(Span::styled(m, ms));
                if sep {
                    spans.push(Span::styled(" ", st));
                }
            }
            if !close.is_empty() {
                spans.push(Span::styled(close.to_owned(), st));
            }
            if sep {
                spans.push(Span::styled(
                    "\u{2502}",
                    Style::new().fg(t.c(t.guide)).bg(t.c(bg)),
                ));
            }
            self.tab_hits.push(TabHit {
                x0: x,
                x1: x + w,
                tab: i,
                close_x: (!close.is_empty()).then(|| x + w - 1),
            });
            x += w;
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::new().bg(t.c(t.bg_dark))),
            area,
        );
    }

    // ---- file tree -------------------------------------------------------------

    fn render_tree(&mut self, frame: &mut Frame, area: Rect) {
        let t = self.theme;
        let focused = self.focus() == Focus::Tree;
        let icons = self.icons;
        let rows = area.height.saturating_sub(2) as usize;
        let current = self.doc.canon.clone();
        let git_marks = self.tree_git_marks();
        let Some(tree) = self.tree_mut() else { return };
        tree.keep_visible(rows);
        let w = area.width.saturating_sub(1) as usize;
        // Sideways scroll stops once the widest visible row fits.
        let widest = tree
            .nodes
            .iter()
            .skip(tree.scroll)
            .take(rows)
            .map(|n| 2 * n.depth + 3 + n.name.width())
            .max()
            .unwrap_or(0);
        tree.hscroll = tree.hscroll.min(widest.saturating_sub(w.saturating_sub(2)));
        let hs = tree.hscroll;
        let dim = Style::new().fg(t.c(t.comment)).bg(t.c(t.bg_dark));
        // The focused pane wears the accent: header, border, selection.
        let header = if focused {
            Style::new()
                .fg(t.c(t.blue))
                .bg(t.c(t.bg_dark))
                .add_modifier(Modifier::BOLD)
        } else {
            dim
        };

        let mut lines: Vec<Line> = vec![match &tree.mode {
            crate::tree::TreeMode::Browse => Line::styled(
                if focused {
                    " Files  (focused)"
                } else {
                    " Files"
                },
                header,
            ),
            crate::tree::TreeMode::Filter { query } => Line::from(vec![
                Span::styled(" Filter: ", dim),
                Span::styled(
                    query.clone(),
                    Style::new().fg(t.c(t.yellow)).bg(t.c(t.bg_dark)),
                ),
                Span::styled("  Esc clears", dim),
            ]),
        }];
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {} ", icons.folder(true)),
                Style::new().fg(t.c(t.blue)),
            ),
            Span::styled(
                // The end of a long root is what tells folders apart.
                cut_left(
                    &home_relative(&tree.root),
                    usize::from(area.width).saturating_sub(4),
                ),
                Style::new().fg(t.c(t.blue)).add_modifier(Modifier::BOLD),
            ),
        ]));
        let end = (tree.scroll + rows).min(tree.nodes.len());
        for (i, n) in tree.nodes.iter().enumerate().take(end).skip(tree.scroll) {
            let is_current = current.as_ref() == Some(&n.path);
            let icon = if let crate::tree::NodeKind::Dir { open } = n.kind {
                icons.folder(open)
            } else {
                icons.file(&n.path)
            };
            let selected = i == tree.selected;
            let row_bg = match (selected, focused) {
                (true, true) => t.blue,
                (true, false) => t.bg_hl,
                _ => t.bg_dark,
            };
            let indent = "  ".repeat(n.depth);
            let used = 1 + indent.len() + icon.width() + 1 + n.name.width();
            use crate::git::FileState as G;
            let git = git_marks.as_ref().and_then(|m| m.get(&n.path));
            let name_fg = match (selected && focused, is_current, n.ignored, git) {
                (true, ..) => t.bg_dark,
                (false, _, _, Some(G::Conflicted)) => t.red,
                (false, _, _, Some(G::Modified)) => t.yellow,
                (false, _, _, Some(G::Added)) => t.green,
                (false, _, _, Some(G::Untracked)) => t.teal,
                (false, true, ..) => t.blue,
                (false, false, true, _) | (false, false, false, Some(G::Ignored)) => t.comment,
                (false, false, false, None) => t.fg_dim,
            };
            let mut name_style = Style::new().fg(t.c(name_fg)).bg(t.c(row_bg));
            if is_current {
                name_style = name_style.add_modifier(Modifier::BOLD);
            }
            // A letter, not only a colour, says what git thinks (as in VS
            // Code): M modified, A added, U untracked, ! conflicted; a dot on
            // a folder with changes inside.
            let letter = match (git, n.is_dir()) {
                (Some(G::Ignored) | None, _) => None,
                (Some(_), true) => Some('\u{2022}'),
                (Some(G::Modified), false) => Some('M'),
                (Some(G::Added), false) => Some('A'),
                (Some(G::Untracked), false) => Some('U'),
                (Some(G::Conflicted), false) => Some('!'),
            };
            let pad = (w + hs).saturating_sub(used);
            let (pad, tail) = match letter {
                Some(c) if pad >= 3 => (pad - 2, format!("{c} ")),
                _ => (pad, String::new()),
            };
            lines.push(Line::from(skip_cols(
                vec![
                    Span::styled(format!(" {indent}"), Style::new().bg(t.c(row_bg))),
                    Span::styled(
                        format!("{icon} "),
                        Style::new()
                            .fg(t.c(match (selected && focused, n.is_dir()) {
                                (true, _) => t.bg_dark,
                                (false, true) => t.blue,
                                (false, false) => t.cyan,
                            }))
                            .bg(t.c(row_bg)),
                    ),
                    Span::styled(n.name.clone(), name_style),
                    Span::styled(" ".repeat(pad), Style::new().bg(t.c(row_bg))),
                    Span::styled(tail, name_style.remove_modifier(Modifier::BOLD)),
                ],
                hs,
            )));
        }
        if tree.hidden_at_root > 0 && end == tree.nodes.len() {
            lines.push(Line::styled(
                format!(" {{{} hidden items}}", tree.hidden_at_root),
                dim,
            ));
        }
        let inner = Rect {
            width: area.width.saturating_sub(1),
            ..area
        };
        frame.render_widget(
            Paragraph::new(lines).style(Style::new().bg(t.c(t.bg_dark)).fg(t.c(t.fg_dim))),
            inner,
        );
        // Right border: accent while the tree has the keys.
        let sep = Style::new()
            .fg(t.c(if focused { t.blue } else { t.guide }))
            .bg(t.c(t.bg_dark));
        let x = area.right().saturating_sub(1);
        for y in area.y..area.bottom() {
            frame.buffer_mut()[(x, y)]
                .set_symbol("\u{2502}")
                .set_style(sep);
        }
    }

    // ---- editor ----------------------------------------------------------------

    /// Draw the live document; returns the cursor's screen position.
    pub(crate) fn render_editor(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        diags: &Diags,
    ) -> Option<(u16, u16)> {
        let t = self.theme;
        self.sync_breakpoints();
        self.doc.editor.set_viewport_height(area.height as usize);
        let gutter = self.gutter_width();
        let width = (area.width as usize).saturating_sub(gutter);
        let focused = self.editor_focused() && matches!(self.overlay, Overlay::None);
        let page = self.rendered_preview().is_some();
        let show_guides = self.doc_settings().indent_guides && !page;
        let wrap = self.wrap_for(width, page);
        self.doc.editor.set_wrap(wrap);
        let wrapped = wrap != skink_core::Wrap::Off;

        // Screen rows, top to bottom: buffer lines (closed folds skipped),
        // or their wrapped parts.
        let vrows = self.doc.editor.visual_rows(area.height as usize);
        let rows: Vec<usize> = vrows.iter().map(|r| r.line).collect();
        let first = rows.first().copied().unwrap_or(self.doc.editor.scroll);
        let last = rows.last().map_or(first, |l| l + 1);
        let sticky = self.sticky_lines(&rows, area.height as usize);
        let sticky_syntax: Vec<_> = sticky
            .iter()
            .map(|&h| self.syntax_styles(h, h + 1).pop().unwrap_or_default())
            .collect();

        // Horizontal scroll follows the cursor unless the user scrolled
        // sideways and has not moved the cursor since.
        let ed = &self.doc.editor;
        let tab = ed.tab_width;
        let labels = self.inline_labels(ed.cursor.line);
        let before = labels
            .iter()
            .filter(|l| l.0 <= ed.cursor.col && l.3 == inline::Side::Before);
        let cursor_x =
            crate::text::display_col(&ed.buffer.line_text(ed.cursor.line), ed.cursor.col, tab)
                + before.map(|l| l.1.width()).sum::<usize>();
        let widest = (first..last)
            .map(|l| {
                let text = ed.buffer.line_text(l);
                crate::text::display_col(&text, text.chars().count(), tab)
            })
            .max()
            .unwrap_or(0);
        let hv = &mut self.doc.hview;
        if let crate::doc::HMode::Manual { anchor } = hv.mode
            && anchor != ed.cursor
        {
            hv.mode = crate::doc::HMode::FollowCursor;
        }
        match hv.mode {
            crate::doc::HMode::FollowCursor => {
                if cursor_x < hv.offset {
                    hv.offset = cursor_x;
                } else if width > 0 && cursor_x >= hv.offset + width {
                    hv.offset = cursor_x + 1 - width;
                }
            }
            crate::doc::HMode::Manual { .. } => {
                // Never scroll past the longest visible line.
                hv.offset = hv.offset.min(widest.saturating_sub(width / 2));
            }
        }
        if wrapped {
            *hv = crate::doc::HView::START;
        }
        let hscroll = hv.offset;
        let widest = if wrapped { 0 } else { widest };
        self.refresh_inlays(first, last);
        self.refresh_folds();
        self.follow_edits();
        let mut row_inlines: Vec<Vec<Inline>> = Vec::with_capacity(vrows.len());
        let syntax = self.syntax_styles(first, last);
        let occurrences = match focused {
            true => self.occurrences_in(first, last),
            false => Vec::new(),
        };
        let bulb = self.bulb_line();
        let git_marks = self.git_gutter(&rows);
        let blame = if focused {
            self.inline_blame_text()
        } else {
            None
        };
        let mut buttons: Vec<(u16, u16, u16, usize, &'static str)> = Vec::new();
        // Debugger: breakpoint glyphs, the stopped line, inline values.
        let breakpoints: Vec<(usize, &'static str, Rgb)> = match self.doc.canon.as_deref() {
            Some(p) => self
                .debug
                .breakpoints_in(p)
                .iter()
                .map(|b| {
                    use crate::debug::BpState;
                    use skink_dap::BreakKind;
                    let (g, c) = match (&b.state, &b.kind) {
                        (BpState::Rejected(_), _) => (self.icons.breakpoint_off(), t.comment),
                        (_, BreakKind::Log(_)) => (self.icons.logpoint(), t.purple),
                        (_, BreakKind::Condition(_) | BreakKind::HitCount(_)) => {
                            (self.icons.breakpoint_cond(), t.red)
                        }
                        (_, BreakKind::Plain) => (self.icons.breakpoint(), t.red),
                    };
                    (b.line, g, c)
                })
                .collect(),
            None => Vec::new(),
        };
        let stopped = self.stopped_line();
        let inline_values: Vec<Option<String>> = match stopped {
            Some(_) => rows
                .iter()
                .map(|&i| self.inline_values(i, &self.doc.editor.buffer.line_text(i)))
                .collect(),
            None => Vec::new(),
        };
        let conflicts = self.doc.conflicts().to_vec();
        let mut links = Vec::new();
        let ed = &self.doc.editor;
        let sel = ed
            .selection()
            .map(|(s, e)| (ed.cursor_at(s), ed.cursor_at(e)));
        let guide = show_guides.then(|| (self.icons.guide(), Style::new().fg(t.c(t.guide))));
        let marks = match page {
            true => None,
            false => crate::text::Marks::of(
                self.doc_settings().whitespace,
                self.icons,
                Style::new().fg(t.c(t.guide)),
            ),
        };

        let mut lines = Vec::with_capacity(rows.len());
        for (r, vr) in vrows.iter().enumerate() {
            let i = vr.line;
            let text = ed.buffer.line_text(i);
            let len = text.chars().count();
            // A wrapped row is drawn like its line scrolled to the row.
            let rh = if wrapped {
                crate::text::display_col(&text, vr.start, tab)
            } else {
                hscroll
            };
            let until = if vr.last { usize::MAX } else { vr.end };
            let is_cur = i == ed.cursor.line;
            let range = sel.and_then(|(s, e)| line_selection(i, s, e, len));
            let mut row_bg = if is_cur && focused && sel.is_none() {
                t.bg_hl
            } else {
                t.bg
            };
            let mut fg = t.fg;
            if let Some(c) = conflicts.iter().find(|c| c.start <= i && i <= c.end) {
                if i == c.start {
                    (row_bg, fg) = (t.bg_hl, t.green);
                } else if i == c.end {
                    (row_bg, fg) = (t.bg_hl, t.blue);
                } else if i == c.mid || Some(i) == c.base {
                    (row_bg, fg) = (t.bg_hl, t.comment);
                } else if i < c.base.unwrap_or(c.mid) {
                    row_bg = t.diff_ours;
                } else if i > c.mid {
                    row_bg = t.diff_theirs;
                }
            }
            if stopped == Some(i) {
                row_bg = t.debug_line;
            }
            let breakpoint = breakpoints.iter().find(|b| b.0 == i);
            let (sign, sign_fg) = match diags.lines.get(&i) {
                _ if stopped == Some(i) => (self.icons.stopped(), t.yellow),
                _ if breakpoint.is_some() => breakpoint.map_or((" ", t.line_nr), |b| (b.1, b.2)),
                Some(Severity::Error) => (self.icons.error(), t.red),
                Some(Severity::Warning) => (self.icons.warning(), t.yellow),
                Some(_) => (self.icons.info(), t.cyan),
                None if bulb == Some(i) => (self.icons.bulb(), t.yellow),
                None if ed.folds().at_header(i).is_some() => (self.icons.folded(), t.comment),
                None if is_cur && ed.fold_range_at(i).is_some() => {
                    (self.icons.foldable(), t.comment)
                }
                None => (" ", t.line_nr),
            };
            let mut num_style = Style::new()
                .fg(t.c(if is_cur { t.blue } else { t.line_nr }))
                .bg(t.c(row_bg));
            if is_cur {
                num_style = num_style.add_modifier(Modifier::BOLD);
            }
            let hl = syntax.get(i - first).map_or(&[][..], Vec::as_slice);
            let tokens = self.token_styles(i);
            let problems: Vec<StyleSpan> = diags.marks.get(&i).map_or_else(Vec::new, |m| {
                m.iter()
                    .map(|m| (m.0, m.1, problem_style(m.2, &m.3, &t)))
                    .collect()
            });
            let marked = (!tokens.is_empty() || !problems.is_empty())
                .then(|| layered(hl, &tokens, &problems));
            let ls = crate::text::LineStyle {
                base: Style::new().fg(t.c(fg)).bg(t.c(row_bg)),
                hl: marked.as_deref().unwrap_or(hl),
                sel: range,
                sel_style: Style::new().bg(t.c(t.bg_sel)),
                sel_eol: range.is_some_and(|(_, e)| e > len),
                guide,
                marks,
                tab,
            };
            let (git_glyph, git_fg) = git_marks[r].unwrap_or((" ", t.line_nr));
            let mut row = if page {
                // Three spans, like the gutter, so virtual text lands right.
                let margin = Style::new().bg(t.c(row_bg));
                vec![
                    Span::styled(" ", margin),
                    Span::styled("", margin),
                    Span::styled(" ", margin),
                ]
            } else if vr.row > 0 {
                // A continued line: no number, a dim mark.
                let bg = Style::new().bg(t.c(row_bg));
                vec![
                    Span::styled(" ", bg),
                    Span::styled(
                        format!("{:>w$}", "\u{21aa}", w = gutter - 2),
                        Style::new().fg(t.c(t.guide)).bg(t.c(row_bg)),
                    ),
                    Span::styled(git_glyph, Style::new().fg(t.c(git_fg)).bg(t.c(row_bg))),
                ]
            } else {
                vec![
                    Span::styled(sign, Style::new().fg(t.c(sign_fg)).bg(t.c(row_bg))),
                    Span::styled(format!("{:>w$}", i + 1, w = gutter - 2), num_style),
                    Span::styled(git_glyph, Style::new().fg(t.c(git_fg)).bg(t.c(row_bg))),
                ]
            };
            row.extend(crate::text::spans_until(&text, rh, width, until, &ls));
            if let Some(md) = self.rendered_preview() {
                for l in md.links.iter().filter(|l| l.line == i) {
                    let at = |col| {
                        let x = crate::text::display_col(&text, col, tab);
                        (area.x as usize + gutter + x.saturating_sub(rh)) as u16
                    };
                    let (x0, x1) = (at(l.start), at(l.end).min(area.right()));
                    links.push(crate::screen::Link {
                        y: area.y + r as u16,
                        x0,
                        x1,
                        url: l.url.clone(),
                    });
                }
            }
            // Right to left so earlier columns stay valid.
            let inlines = self.inlines(vr, &text, rh);
            for item in inlines.iter().rev() {
                let style = Style::new().fg(t.c(item.fg)).bg(t.c(row_bg));
                insert_virtual(&mut row, 3, item.x, Span::styled(item.label.clone(), style));
            }
            // What follows the line goes after all of them.
            let end = crate::text::display_col(&text, len, tab) + 1 + inline::shift(&inlines, len);
            row_inlines.push(inlines);
            if let Some(f) = ed.folds().at_header(i).filter(|_| vr.last) {
                let n = f.hidden_lines();
                if let Some(at) = end.checked_sub(rh) {
                    insert_virtual(
                        &mut row,
                        3,
                        at,
                        Span::styled(
                            format!("\u{22ef} {n} line{} ", if n == 1 { "" } else { "s" }),
                            Style::new().fg(t.c(t.comment)).bg(t.c(t.bg_hl)),
                        ),
                    );
                }
            }
            if let Some(c) = conflicts.iter().find(|c| c.start == i && vr.last)
                && let Some(mut at) = (end + 1).checked_sub(rh)
            {
                let _ = c;
                let dim = Style::new().fg(t.c(t.comment)).bg(t.c(row_bg));
                let labels: [(&str, Option<&'static str>, Rgb); 6] = [
                    ("Accept ", None, t.comment),
                    ("ours", Some("AcceptOurs"), t.green),
                    (" | ", None, t.comment),
                    ("theirs", Some("AcceptTheirs"), t.blue),
                    (" | ", None, t.comment),
                    ("both", Some("AcceptBoth"), t.purple),
                ];
                for (label, action, fg) in labels {
                    let style = match action {
                        Some(_) => Style::new()
                            .fg(t.c(fg))
                            .bg(t.c(row_bg))
                            .add_modifier(Modifier::UNDERLINED),
                        None => dim,
                    };
                    insert_virtual(&mut row, 3, at, Span::styled(label, style));
                    let w = label.width();
                    if let Some(a) = action {
                        let x = area.x as usize + gutter + at;
                        if x + w <= area.right() as usize {
                            buttons.push((x as u16, w as u16, area.y + r as u16, i, a));
                        }
                    }
                    at += w;
                }
            }
            if let Some(Some(v)) = inline_values.get(r).filter(|_| vr.last)
                && let Some(at) = end.checked_sub(rh)
            {
                insert_virtual(
                    &mut row,
                    3,
                    at,
                    Span::styled(
                        v.clone(),
                        Style::new()
                            .fg(t.c(t.cyan))
                            .bg(t.c(row_bg))
                            .add_modifier(Modifier::ITALIC),
                    ),
                );
            } else if is_cur
                && vr.last
                && let Some(b) = &blame
                && end >= rh
            {
                // After everything already on the row (inlay hints, a fold's
                // "N lines"), and only in the room left: never over code.
                // The current line is padded to the width for its colour:
                // what counts is where the last visible character ends.
                let all: String = row[3..].iter().map(|s| s.content.as_ref()).collect();
                let used = all.trim_end().width().max(end - rh);
                let room = width.saturating_sub(used);
                if room >= 12 {
                    insert_virtual(
                        &mut row,
                        3,
                        used,
                        Span::styled(
                            truncate(b, room),
                            Style::new()
                                .fg(t.c(t.comment))
                                .bg(t.c(row_bg))
                                .add_modifier(Modifier::ITALIC),
                        ),
                    );
                }
            }
            lines.push(Line::from(row));
        }
        self.extras.links.extend(links);
        for (x, w, y, line, action) in buttons {
            self.add_conflict_button(x, w, y, line, action);
        }
        frame.render_widget(Paragraph::new(lines), area);
        if page && !wrapped && hscroll == 0 {
            self.place_rendered(frame, area, gutter, &rows);
        }
        self.render_rulers(frame, area, rows.len(), gutter, hscroll);
        self.render_sticky(frame, area, &sticky, sticky_syntax, gutter, hscroll);
        self.render_hscrollbar(frame, area, gutter, width, widest, hscroll);
        if self.pass == crate::splits::Pass::Focused {
            self.render_start(frame, area, gutter);
        }
        let find_lines = self.find_match_lines();
        self.render_scroll_marks(frame, area, diags, &find_lines);
        let brackets = self.doc.bracket_pair();
        // Screen (row, column) of a buffer position: its row, below the
        // sticky headers, and its cell in that row.
        let ed = &self.doc.editor;
        type Shift = fn(&[Inline], usize) -> usize;
        let place = |line: usize, col: usize, shift: Shift| -> Option<(usize, usize)> {
            let r = vrows
                .iter()
                .position(|v| v.line == line && v.holds(col))
                .filter(|&r| r >= sticky.len())?;
            let text = ed.buffer.line_text(line);
            let x0 = if wrapped {
                crate::text::display_col(&text, vrows[r].start, tab)
            } else {
                hscroll
            };
            let x = crate::text::display_col(&text, col, tab);
            let added = shift(row_inlines.get(r)?, col);
            Some((r, x.checked_sub(x0)? + added + gutter))
        };

        // Extra cursors: their selections, then a block at each head.
        let cell = |idx: usize| -> Option<(u16, u16)> {
            let c = ed.cursor_at(idx);
            let (row, col) = place(c.line, c.col, inline::shift)?;
            (row < area.height as usize && col < area.width as usize)
                .then(|| (area.x + col as u16, area.y + row as u16))
        };
        let last_line = ed.buffer.len_lines() - 1;
        let bottom = last.saturating_sub(1).min(last_line);
        let vis_lo = ed.buffer.line_to_char(first.min(last_line));
        let vis_hi = ed.buffer.line_to_char(bottom) + ed.buffer.line_len(bottom);
        // While the find bar is open, every visible match is marked.
        if let Overlay::Prompt(p) = &self.overlay
            && let PromptKind::Find { within, .. } = p.kind
            && !p.input.is_empty()
            && let Ok(re) = ed.search_opts.compile(&p.input)
        {
            let current = ed.selection();
            let (lo, hi) = match within {
                skink_core::Within::File => (vis_lo, vis_hi),
                skink_core::Within::Range(a, b) => (vis_lo.max(a), vis_hi.min(b)),
            };
            for (a, b) in ed.matches_in(&re, lo, hi.max(lo)) {
                if Some((a, b)) == current {
                    continue;
                }
                for idx in a..b {
                    if let Some(pos) = cell(idx) {
                        frame.buffer_mut()[pos].set_bg(t.c(t.bg_search));
                    }
                }
            }
        }
        if focused {
            for (a, b, access) in occurrences {
                for idx in a..b {
                    if let Some(pos) = cell(idx) {
                        let at = &mut frame.buffer_mut()[pos];
                        at.set_bg(t.c(t.occurrence_bg(access)));
                        if access == skink_lsp::Access::Write {
                            at.modifier |= Modifier::UNDERLINED;
                        }
                    }
                }
            }
        }
        for s in ed.secondary() {
            if let Some((a, b)) = s.range() {
                for idx in a.max(vis_lo)..b.min(vis_hi) {
                    if let Some(pos) = cell(idx) {
                        frame.buffer_mut()[pos].set_bg(t.c(t.bg_sel));
                    }
                }
            }
            if let Some(pos) = cell(s.head) {
                frame.buffer_mut()[pos].set_style(Style::new().add_modifier(Modifier::REVERSED));
            }
        }

        // Matching bracket pair: bold + underlined over the syntax colour.
        if let Some((open, close)) = brackets {
            let style = Style::new()
                .fg(t.c(t.orange))
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
            for idx in [open, close] {
                if let Some(pos) = cell(idx) {
                    frame.buffer_mut()[pos].set_style(style);
                }
            }
        }

        // Off screen to the left or right: no cursor drawn.
        let (row, col) = place(ed.cursor.line, ed.cursor.col, inline::cursor_shift)?;
        if row >= area.height as usize || col < gutter || col >= area.width as usize {
            return None;
        }
        let pos = (area.x + col as u16, area.y + row as u16);
        if focused {
            place_cursor(frame, pos.0, pos.1);
        }
        Some(pos)
    }

    /// A thin thumb on the bottom row when visible lines are wider than the
    /// view (only the thumb is drawn, so that row's text stays readable).
    fn render_hscrollbar(
        &self,
        frame: &mut Frame,
        area: Rect,
        gutter: usize,
        width: usize,
        widest: usize,
        offset: usize,
    ) {
        // The cursor may sit one past the widest line's end.
        let content = (widest + 1).max(offset + width);
        if width < 8 || area.height < 3 || (widest < width && offset == 0) {
            return;
        }
        let len = (width * width / content).max(2);
        let start = (offset * width / content).min(width - len);
        let y = area.bottom() - 1;
        // An underline, so the text on that row stays readable.
        let under = Style::new()
            .add_modifier(ratatui::style::Modifier::UNDERLINED)
            .underline_color(self.theme.c(self.theme.comment));
        for dx in start..start + len {
            let x = area.x + (gutter + dx) as u16;
            frame.buffer_mut()[(x, y)].set_style(under);
        }
    }

    /// Syntax colours per visible line (char columns).
    pub(crate) fn syntax_styles(
        &mut self,
        first: usize,
        last: usize,
    ) -> Vec<Vec<(usize, usize, Style)>> {
        let n = last.saturating_sub(first);
        if let Some(styles) = self.git_view_styles(first, last) {
            return styles;
        }
        if let Some(r) = self.rendered_preview() {
            let theme = self.theme;
            let code = Style::new().bg(theme.c(theme.code_bg()));
            let buf = &self.doc.editor.buffer;
            return (first..last)
                .map(|i| {
                    let spans = r.spans.get(i).map_or(&[][..], Vec::as_slice);
                    let styled = spans.iter().map(|s| (s.start, s.end, theme.hl_style(s.hl)));
                    let Some(crate::preview::LineKind::Code { from }) = r.kinds.get(i).copied()
                    else {
                        return styled.collect();
                    };
                    // A code panel: its background under and between the
                    // syntax colours.
                    let len = buf.line_text(i).chars().count();
                    let mut out = Vec::new();
                    let mut at = from;
                    for (s, e, st) in styled {
                        if e <= from {
                            out.push((s, e, st));
                            continue;
                        }
                        if s > at {
                            out.push((at, s, code));
                        }
                        out.push((s.max(from), e, code.patch(st)));
                        at = e;
                    }
                    if at < len {
                        out.push((at, len, code));
                    }
                    out
                })
                .collect();
        }
        // Large files have no `syntax` (see `disk::SizeClass`).
        let buf = &self.doc.editor.buffer;
        let Some(syn) = &mut self.doc.syntax else {
            // Git's own files have no grammar: comments, rebase verbs.
            if let Some(l) = self.doc.role.lean() {
                let theme = self.theme;
                return (first..last)
                    .map(|i| {
                        crate::lean::git_styles(l.kind, &buf.line_text(i))
                            .into_iter()
                            .map(|(s, e, hl)| (s, e, theme.hl_style(hl)))
                            .collect()
                    })
                    .collect();
            }
            return vec![Vec::new(); n];
        };
        syn.refresh(buf, self.wake.as_ref(), (first, last));
        let crate::doc::Shown::Tree { text, .. } = &syn.shown else {
            return vec![Vec::new(); n]; // first parse of a big file still running
        };
        let theme = self.theme;
        syn.hl
            .highlights(text, first, last)
            .into_iter()
            .map(|line| {
                line.into_iter()
                    .map(|s| (s.start, s.end, theme.hl_style(s.hl)))
                    .collect()
            })
            .collect()
    }

    /// A rounded box under the cursor with the diagnostic on its line.
    fn render_diag_popup(
        &self,
        frame: &mut Frame,
        area: Rect,
        (cx, cy): (u16, u16),
        diags: &Diags,
    ) {
        let Some((sev, msg)) = &diags.here else {
            return;
        };
        if !self.editor_focused()
            || matches!(self.overlay, Overlay::Prompt(_))
            || self.doc.editor.message.is_some()
        {
            return;
        }
        let t = &self.theme;
        let (color, icon) = match sev {
            Severity::Error => (t.red, self.icons.error()),
            Severity::Warning => (t.yellow, self.icons.warning()),
            _ => (t.cyan, self.icons.info()),
        };
        let max_w = (area.width as usize).saturating_sub(6).clamp(10, 70);
        let mut wrapped = wrap(msg, max_w, 8);
        wrapped.truncate(6);
        let inner_w = wrapped.iter().map(|l| l.width()).max().unwrap_or(0) + 2;
        let w = (inner_w as u16 + 2).min(area.width);
        let h = wrapped.len() as u16 + 2;
        let y = if cy + 1 + h <= area.bottom() {
            cy + 1
        } else {
            cy.saturating_sub(h)
        };
        let rect = Rect {
            x: cx.min(area.right().saturating_sub(w)),
            y,
            width: w,
            height: h,
        };
        if rect.bottom() > area.bottom() || y < area.y {
            return;
        }
        frame.render_widget(Clear, rect);
        let block = Block::new()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(t.c(color)))
            .style(Style::new().bg(t.c(t.bg_popup)).fg(t.c(t.fg)))
            .title(Span::styled(
                format!(" {icon} "),
                Style::new().fg(t.c(color)),
            ))
            .title_alignment(Alignment::Left);
        let lines: Vec<Line> = wrapped
            .into_iter()
            .map(|l| Line::raw(format!(" {l}")))
            .collect();
        frame.render_widget(Paragraph::new(lines).block(block), rect);
    }

    /// Completion list (with a docs panel) or an info box at the cursor.
    fn render_intel_popup(&self, frame: &mut Frame, area: Rect, (cx, cy): (u16, u16)) {
        use crate::intel::{InfoKind, Popup};
        if !self.editor_focused() || !matches!(self.overlay, Overlay::None) {
            return;
        }
        let t = &self.theme;
        let place = |w: u16, h: u16, x: u16| -> Option<Rect> {
            let w = w.min(area.width);
            let below = cy + 1 + h <= area.bottom();
            let y = if below { cy + 1 } else { cy.checked_sub(h)? };
            (y >= area.y).then_some(Rect {
                x: x.min(area.right().saturating_sub(w)),
                y,
                width: w,
                height: h,
            })
        };
        let block = |color, title: String| {
            Block::new()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::new().fg(t.c(color)))
                .style(Style::new().bg(t.c(t.bg_popup)).fg(t.c(t.fg)))
                .title(Span::styled(title, Style::new().fg(t.c(color))))
        };
        match &self.intel.popup {
            Popup::Closed => {}
            Popup::Completion(c) => {
                const ROWS: usize = 10;
                let typed = self.doc.editor.cursor_idx().saturating_sub(c.start) as u16;
                let x = cx.saturating_sub(typed + 1);
                let start = c.selected.saturating_sub(ROWS - 1);
                let shown: Vec<usize> = c.ranked.iter().skip(start).take(ROWS).copied().collect();
                let label_w = shown
                    .iter()
                    .map(|&i| c.items[i].label.width())
                    .max()
                    .unwrap_or(0)
                    .clamp(12, 40);
                let detail_w = 24;
                let w = (label_w + detail_w + 5) as u16;
                let h = shown.len() as u16 + 2;
                let Some(rect) = place(w, h, x) else { return };
                frame.render_widget(Clear, rect);
                let title = format!(" {}/{} ", c.selected + 1, c.ranked.len());
                let inner_w = rect.width.saturating_sub(2) as usize;
                let lines: Vec<Line> = shown
                    .iter()
                    .enumerate()
                    .map(|(row, &i)| {
                        let it = &c.items[i];
                        let sel = start + row == c.selected;
                        let bg = t.c(if sel { t.bg_sel } else { t.bg_popup });
                        let label = truncate(&it.label, label_w);
                        let room = inner_w.saturating_sub(label.width() + 2);
                        let detail = truncate(crate::intel::item_detail(it), room);
                        let pad = inner_w.saturating_sub(1 + label.width() + 1 + detail.width());
                        Line::from(vec![
                            Span::styled(
                                format!(" {label}"),
                                Style::new().fg(t.c(if sel { t.blue } else { t.fg })).bg(bg),
                            ),
                            Span::styled(" ".repeat(pad + 1), Style::new().bg(bg)),
                            Span::styled(detail, Style::new().fg(t.c(t.comment)).bg(bg)),
                        ])
                    })
                    .collect();
                frame.render_widget(Paragraph::new(lines).block(block(t.blue, title)), rect);
                // Docs of the selected item beside the list, when there is room.
                let docs = c
                    .ranked
                    .get(c.selected)
                    .and_then(|&i| c.items[i].documentation.as_deref())
                    .unwrap_or_default();
                let free = area.right().saturating_sub(rect.right());
                if !docs.trim().is_empty() && free >= 26 {
                    let dw = free.min(64);
                    let docs = crate::preview::render_popup(docs, usize::from(dw) - 4);
                    let ls = self.rendered_rows(&docs, 16);
                    let dr = Rect {
                        x: rect.right(),
                        y: rect.y,
                        width: dw,
                        height: (ls.len() as u16 + 2).min(area.bottom() - rect.y),
                    };
                    frame.render_widget(Clear, dr);
                    frame.render_widget(
                        Paragraph::new(ls).block(block(t.comment, " docs ".into())),
                        dr,
                    );
                }
            }
            Popup::Info(info) => {
                let max_w = (area.width as usize).saturating_sub(4).clamp(20, 90);
                let mut rows: Vec<Line> = Vec::new();
                for (n, l) in info.lines.iter().enumerate() {
                    match (&info.kind, n) {
                        (
                            InfoKind::Signature {
                                active: Some((a, b)),
                            },
                            0,
                        ) => {
                            let chars: Vec<char> = l.chars().collect();
                            let part = |r: std::ops::Range<usize>| -> String {
                                chars[r.start.min(chars.len())..r.end.min(chars.len())]
                                    .iter()
                                    .collect()
                            };
                            rows.push(Line::from(vec![
                                Span::raw(format!(" {}", part(0..*a))),
                                Span::styled(
                                    part(*a..*b),
                                    Style::new().fg(t.c(t.orange)).add_modifier(Modifier::BOLD),
                                ),
                                Span::raw(part(*b..chars.len())),
                            ]));
                        }
                        (InfoKind::Peek { .. }, _) => {
                            rows.push(Line::raw(format!(" {}", truncate(l, max_w - 2))))
                        }
                        _ => rows.extend(
                            wrap(l, max_w - 2, 4)
                                .into_iter()
                                .map(|w| Line::raw(format!(" {w}"))),
                        ),
                    }
                    if rows.len() >= 16 {
                        break;
                    }
                }
                if !info.docs.trim().is_empty() {
                    if !rows.is_empty() {
                        rows.push(Line::default());
                    }
                    let docs = crate::preview::render_popup(&info.docs, max_w - 2);
                    rows.extend(self.rendered_rows(&docs, 20));
                }
                let w = rows.iter().map(Line::width).max().unwrap_or(10) as u16 + 3;
                let h = rows.len() as u16 + 2;
                let (color, title) = match &info.kind {
                    InfoKind::Hover => (t.cyan, " info ".to_owned()),
                    InfoKind::Signature { .. } => (t.purple, " signature ".to_owned()),
                    InfoKind::Peek { title } => (t.blue, format!(" {title} ")),
                };
                let Some(rect) = place(w.max(title.width() as u16 + 4), h, cx) else {
                    return;
                };
                frame.render_widget(Clear, rect);
                frame.render_widget(Paragraph::new(rows).block(block(color, title)), rect);
            }
        }
    }

    /// Rendered Markdown as popup rows, at most `max` of them.
    fn rendered_rows(&self, r: &crate::preview::Rendered, max: usize) -> Vec<Line<'static>> {
        let t = &self.theme;
        let code = Style::new().bg(t.c(t.code_bg()));
        let total = r.text.lines().count();
        let mut rows: Vec<Line> = r
            .text
            .lines()
            .enumerate()
            .take(max)
            .map(|(n, text)| {
                let from = match r.kinds[n] {
                    crate::preview::LineKind::Code { from } => from,
                    crate::preview::LineKind::Text | crate::preview::LineKind::Picture => {
                        usize::MAX
                    }
                };
                let chars: Vec<char> = text.chars().collect();
                let mut out = vec![Span::raw(" ")];
                let mut push = |a: usize, b: usize, style: Style| {
                    let (a, b) = (a.min(chars.len()), b.min(chars.len()));
                    if a < b {
                        let style = if a >= from { code.patch(style) } else { style };
                        out.push(Span::styled(chars[a..b].iter().collect::<String>(), style));
                    }
                };
                // Cut at the panel's edge too, so each piece is inside or out.
                let mut at = 0;
                for s in &r.spans[n] {
                    let start = s.start.max(at);
                    for (a, b) in [(at, start.min(from)), (from.max(at), start)] {
                        push(a, b, Style::new());
                    }
                    push(start, s.end, t.hl_style(s.hl));
                    at = s.end.max(at);
                }
                for (a, b) in [(at, from), (from.max(at), chars.len())] {
                    push(a, b, Style::new());
                }
                Line::from(out)
            })
            .collect();
        if total > max {
            rows.pop();
            rows.push(Line::styled(" …", Style::new().fg(t.c(t.comment))));
        }
        rows
    }

    // ---- overlays ----------------------------------------------------------------

    /// Centered quick-open overlay: the list, plus a preview of the selected
    /// file beside it when the terminal is wide enough.
    fn render_picker(&self, frame: &mut Frame, full: Rect) {
        let Overlay::Picker(p) = &self.overlay else {
            return;
        };
        let t = &self.theme;
        let has_preview = !matches!(p.preview, picker::Preview::Empty) && full.width >= 110;
        let max_w = if has_preview { 170 } else { 90 };
        let w = full
            .width
            .saturating_sub(6)
            .clamp(20, max_w)
            .min(full.width);
        let h = full
            .height
            .saturating_sub(4)
            .clamp(5, if has_preview { 30 } else { 16 })
            .min(full.height);
        let rect = Rect {
            x: full.x + (full.width - w) / 2,
            y: full.y + 2.min(full.height - h),
            width: w,
            height: h,
        };
        frame.render_widget(Clear, rect);
        let walking = match &p.walk {
            picker::Walk::Streaming { .. } => format!(" {} files, scanning… ", p.items.len()),
            picker::Walk::Done { files } => format!(" {files} files "),
            picker::Walk::None => String::new(),
        };
        let block = Block::new()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(t.c(t.blue)))
            .style(Style::new().bg(t.c(t.bg_popup)).fg(t.c(t.fg)))
            .title(Span::styled(
                format!(" {} ", p.mode.title()),
                Style::new().fg(t.c(t.blue)).add_modifier(Modifier::BOLD),
            ))
            .title_bottom(Line::styled(walking, Style::new().fg(t.c(t.comment))).right_aligned());
        let inner = block.inner(rect);
        frame.render_widget(block, rect);
        let (list, preview) = if has_preview {
            let lw = (inner.width * 45 / 100).max(30).min(inner.width);
            (
                Rect { width: lw, ..inner },
                Rect {
                    x: inner.x + lw + 1,
                    width: inner.width.saturating_sub(lw + 1),
                    ..inner
                },
            )
        } else {
            (inner, Rect::default())
        };
        let rows = list.height.saturating_sub(1) as usize;
        let width = list.width as usize;
        let matches = p.matches();
        // In the command palette the prompt's ">" is the mode character
        // (not shown twice as "> >").
        let shown = match p.mode {
            picker::Mode::Commands => p.query().to_owned(),
            _ => p.input.clone(),
        };
        let shown_width = shown.width() as u16;
        let mut lines = vec![Line::from(vec![
            Span::styled(" > ", Style::new().fg(t.c(t.blue))),
            Span::raw(shown),
        ])];
        let start = p.selected.saturating_sub(rows.saturating_sub(1));
        for (i, item) in matches.iter().enumerate().skip(start).take(rows) {
            let bg = t.c(if i == p.selected {
                t.bg_sel
            } else {
                t.bg_popup
            });
            let icon = match &item.target {
                picker::Target::File(f) | picker::Target::Location { path: f, .. } => {
                    self.icons.file(f)
                }
                picker::Target::Tab(_) => self.icons.file(Path::new("")),
                picker::Target::Action(_)
                | picker::Target::Command(_)
                | picker::Target::Script { .. } => " ",
            };
            let tag = if item.tag.is_empty() {
                String::new()
            } else {
                format!(" {} ", item.tag)
            };
            let (label_hits, detail_hits) = p.positions(item);
            let hit = Style::new()
                .fg(t.c(t.orange))
                .bg(bg)
                .add_modifier(Modifier::BOLD);
            let prefix = format!(" {icon} ");
            let label_w = item.label.width();
            let room = width.saturating_sub(prefix.width() + label_w + tag.width() + 2);
            let detail = if item.detail == item.label {
                String::new()
            } else {
                truncate(&item.detail, room)
            };
            // Truncation keeps the head and ends in `…`: drop hits past it.
            let shown = detail.chars().count() - usize::from(detail.ends_with('…'));
            let detail_hits: Vec<usize> = detail_hits.into_iter().filter(|&i| i < shown).collect();
            let used = prefix.width() + label_w + 1 + detail.width() + tag.width();
            let mut spans = vec![Span::styled(prefix, Style::new().fg(t.c(t.fg)).bg(bg))];
            spans.extend(hit_spans(
                &item.label,
                &label_hits,
                Style::new().fg(t.c(t.fg)).bg(bg),
                hit,
            ));
            spans.push(Span::styled(" ", Style::new().bg(bg)));
            spans.extend(hit_spans(
                &detail,
                &detail_hits,
                Style::new().fg(t.c(t.comment)).bg(bg),
                hit.remove_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                " ".repeat(width.saturating_sub(used)),
                Style::new().bg(bg),
            ));
            spans.push(Span::styled(tag, Style::new().fg(t.c(t.teal)).bg(bg)));
            lines.push(Line::from(spans));
        }
        if matches.is_empty() {
            let msg = match p.walk {
                picker::Walk::Streaming { .. } => "   scanning…",
                _ => "   no matches",
            };
            lines.push(Line::styled(msg, Style::new().fg(t.c(t.comment))));
        }
        frame.render_widget(Paragraph::new(lines), list);
        if has_preview {
            self.render_picker_preview(frame, preview, &p.preview);
        }
        let cx = list.x + 3 + shown_width;
        place_cursor(frame, cx.min(list.right().saturating_sub(1)), list.y);
    }

    /// The selected file's first lines (or the lines around a location),
    /// syntax coloured, with line numbers.
    fn render_picker_preview(&self, frame: &mut Frame, area: Rect, preview: &picker::Preview) {
        let t = &self.theme;
        let sep = Block::new()
            .borders(Borders::LEFT)
            .border_style(Style::new().fg(t.c(t.guide)));
        let inner = sep.inner(area);
        frame.render_widget(sep, area);
        let lines: Vec<Line> = match preview {
            picker::Preview::Empty => Vec::new(),
            picker::Preview::Unavailable { .. } => vec![Line::styled(
                " binary or unreadable file",
                Style::new().fg(t.c(t.comment)),
            )],
            picker::Preview::Text {
                lines,
                spans,
                focus,
                first,
                ..
            } => {
                let skip = focus.saturating_sub(3);
                lines
                    .iter()
                    .enumerate()
                    .skip(skip)
                    .take(inner.height as usize)
                    .map(|(i, l)| {
                        let num_style = if i == *focus && first + focus > 0 {
                            Style::new().fg(t.c(t.orange))
                        } else {
                            Style::new().fg(t.c(t.comment))
                        };
                        let mut out =
                            vec![Span::styled(format!("{:>4} ", first + i + 1), num_style)];
                        let chars: Vec<char> =
                            l.chars().map(|c| if c == '\t' { ' ' } else { c }).collect();
                        let mut col = 0;
                        for sp in spans.get(i).into_iter().flatten() {
                            let (a, b) = (sp.start.min(chars.len()), sp.end.min(chars.len()));
                            if a > col {
                                out.push(Span::raw(chars[col..a].iter().collect::<String>()));
                            }
                            if b > a {
                                out.push(Span::styled(
                                    chars[a..b].iter().collect::<String>(),
                                    t.hl_style(sp.hl),
                                ));
                            }
                            col = col.max(b);
                        }
                        if col < chars.len() {
                            out.push(Span::raw(chars[col..].iter().collect::<String>()));
                        }
                        Line::from(out)
                    })
                    .collect()
            }
        };
        frame.render_widget(Paragraph::new(lines), inner);
    }

    fn render_terminal(&mut self, frame: &mut Frame, area: Rect) {
        let t = self.theme;
        let overlay = !matches!(self.overlay, Overlay::None) || self.focus() == Focus::Tree;
        let Some(pane) = self.active_term() else {
            return;
        };
        termview::render(frame.buffer_mut(), area, &pane.screen, &t);
        let c = pane.screen.cursor;
        if !overlay && c.visible && !pane.exited() && c.col < area.width && c.row < area.height {
            frame.set_cursor_position(Position::new(area.x + c.col, area.y + c.row));
        }
    }

    // ---- status line -------------------------------------------------------------

    /// The prompt replaces the status line while it is open.
    fn render_prompt(&self, frame: &mut Frame, area: Rect) {
        let Overlay::Prompt(p) = &self.overlay else {
            return;
        };
        let t = &self.theme;
        let text = format!(" {}{}", p.label, p.input);
        frame.render_widget(Clear, area);
        // A selected (pre-filled) input shows as selected: typing replaces it.
        let input_style = match p.caret {
            crate::prompt::Caret::All => Style::new().bg(t.c(t.bg_sel)).fg(t.c(t.fg)),
            crate::prompt::Caret::At(_) => Style::new(),
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw(format!(" {}", p.label)),
                Span::styled(p.input.clone(), input_style),
            ]))
            .style(Style::new().bg(t.c(t.bg_dark)).fg(t.c(t.fg_dim))),
            area,
        );
        // Completion candidates and errors show to the right of the input.
        let used = text.width() as u16 + 2;
        if let Some(m) = &self.doc.editor.message
            && area.width > used + 4
        {
            let room = Rect {
                x: area.x + used,
                width: area.width - used,
                ..area
            };
            frame.render_widget(
                Paragraph::new(m.as_str())
                    .style(Style::new().bg(t.c(t.bg_dark)).fg(t.c(t.comment))),
                room,
            );
        }
        if !matches!(p.kind, PromptKind::Choice(_)) {
            let before: String = p.input.chars().take(p.caret_index()).collect();
            let at = 1 + p.label.width() + before.width();
            let x = (area.x + at as u16).min(area.right().saturating_sub(1));
            place_cursor(frame, x, area.y);
        }
    }

    /// Status line layout: left spans, a gap, right spans.
    fn render_status_line(&self, frame: &mut Frame, area: Rect, left: Vec<Span>, right: Vec<Span>) {
        let t = &self.theme;
        let width = |v: &[Span]| v.iter().map(|s| s.content.width()).sum::<usize>();
        // The right side (position, file type) always shows; the left is
        // cut with an ellipsis where it would run into it.
        let room = (area.width as usize).saturating_sub(width(&right) + 1);
        let mut left = left;
        if width(&left) > room {
            let mut used = 0;
            let mut kept = Vec::new();
            for s in left {
                let w = s.content.width();
                if used + w <= room {
                    used += w;
                    kept.push(s);
                } else {
                    let rest = room - used;
                    if rest > 0 {
                        kept.push(Span::styled(truncate(&s.content, rest), s.style));
                    }
                    break;
                }
            }
            left = kept;
        }
        let gap = (area.width as usize).saturating_sub(width(&left) + width(&right));
        let mut all = left;
        all.push(Span::raw(" ".repeat(gap)));
        all.extend(right);
        frame.render_widget(
            Paragraph::new(Line::from(all))
                .style(Style::new().bg(t.c(t.bg_dark)).fg(t.c(t.fg_dim))),
            area,
        );
    }

    fn mode_pill(&self, fallback: (&str, Rgb)) -> Vec<Span<'static>> {
        let t = &self.theme;
        let (mode, color) = if self.focus() == Focus::Tree {
            ("TREE", t.purple)
        } else {
            fallback
        };
        let mut v = vec![Span::raw(" ")];
        v.extend(self.pill(mode, t.bg_dark, color, t.bg_dark));
        v
    }

    fn render_term_status(&mut self, frame: &mut Frame, area: Rect) {
        let t = self.theme;
        let mut left = self.mode_pill(("TERM", t.green));
        let Some(pane) = self.active_term() else {
            return;
        };
        let (title, note, (rows, cols)) =
            (pane.title().to_owned(), pane.exit_note(), pane.term.size());
        left.push(Span::styled(format!("  {title}"), self.st(t.fg_dim)));
        if let Some(note) = note {
            let what = self.restart_hint().unwrap_or("press any key to close");
            left.push(Span::styled(format!("  {note}: {what}"), self.st(t.red)));
        }
        let right = vec![
            Span::styled("F12 back to file  ", self.st(t.comment)),
            Span::styled(format!("{cols}x{rows} "), self.st(t.comment)),
        ];
        self.render_status_line(frame, area, left, right);
    }

    fn render_doc_status(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        diags: &Diags,
        crumbs: &[String],
    ) {
        let theme = self.theme;
        let t = &theme;
        let mut hits: Vec<(u16, u16, Crumb)> = Vec::new();
        let end = |left: &[Span]| {
            let w: usize = left.iter().map(|s| s.content.width()).sum();
            (area.x + w as u16).min(area.right())
        };
        let b = &self.doc.editor.buffer;
        let mut left = self.mode_pill(if b.is_read_only() {
            ("VIEW", t.orange)
        } else {
            ("EDIT", t.blue)
        });
        if self.macro_recording() {
            left.push(Span::styled("  ● REC", self.st(t.red)));
        }
        if let Some((text, color)) = self.debug_status() {
            left.push(Span::styled(text, self.st(color)));
        }
        if let Some(br) = &self.doc.git_branch {
            let x0 = end(&left);
            left.push(Span::styled(
                format!("  {} {br}", self.icons.branch()),
                self.st(t.purple),
            ));
            hits.push((x0, end(&left), Crumb::Menu(Spot::Branch)));
        }
        // Relative to the project when inside it; render_status_line cuts
        // the left side (not line:col on the right) when it does not fit.
        let name = b.path().map_or_else(
            || self.doc.title(),
            |p| {
                let abs = self.doc.canon.as_deref().unwrap_or(p);
                // The tree's root, else the working folder, however the file
                // was opened (:conflicts and the tree give absolute paths).
                let cwd = std::env::current_dir().ok();
                self.tree()
                    .and_then(|tr| abs.strip_prefix(&tr.root).ok())
                    .or_else(|| cwd.as_deref().and_then(|c| abs.strip_prefix(c).ok()))
                    .filter(|r| !r.as_os_str().is_empty())
                    .unwrap_or(p)
                    .display()
                    .to_string()
            },
        );
        // A long path keeps its end (the file name) and leaves room for
        // [+] and messages.
        let max = (area.width as usize / 3).max(16);
        let name = if name.width() > max {
            let tail: String = name
                .chars()
                .rev()
                .take(max - 1)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            format!("\u{2026}{tail}")
        } else {
            name
        };
        left.push(Span::raw("  "));
        let x0 = end(&left);
        left.push(Span::styled(name, self.st(t.fg_dim)));
        if self.doc.canon.is_some() {
            hits.push((x0, end(&left), Crumb::File));
        }
        // Said in words too (screen readers read the status line; the tab's
        // dot is a glyph only).
        if b.is_dirty() {
            left.push(Span::styled(" [+]", self.st(t.yellow)));
        }
        if b.is_read_only() {
            left.push(Span::styled(
                format!(" {}", self.icons.lock()),
                self.st(t.orange),
            ));
        }
        for (i, c) in crumbs.iter().enumerate() {
            left.push(Span::styled(" \u{203a} ", self.st(t.comment)));
            let x0 = end(&left);
            left.push(Span::styled(c.clone(), self.st(t.comment)));
            hits.push((x0, end(&left), Crumb::Scope(i)));
        }
        let note = match (&self.doc.editor.message, &diags.here) {
            (Some(m), _) => Some((m.clone(), t.yellow)),
            (None, Some((sev, d))) => Some((
                d.lines().next().unwrap_or("").to_owned(),
                severity_color(t, *sev),
            )),
            _ => None,
        };
        if let Some(s) = self.ai_status() {
            left.push(Span::styled(format!("  {s}"), self.st(t.blue)));
        }
        if let Some((m, c)) = note {
            left.push(Span::styled(format!("  {m}"), self.st(c)));
        }

        let mut right: Vec<Span> = Vec::new();
        for (_, text) in &self.script_status {
            right.push(Span::styled(format!("{text}  "), self.st(t.fg_dim)));
        }
        if diags.errors > 0 {
            right.push(Span::styled(
                format!("{} {} ", self.icons.error(), diags.errors),
                self.st(t.red),
            ));
        }
        if diags.warnings > 0 {
            right.push(Span::styled(
                format!("{} {} ", self.icons.warning(), diags.warnings),
                self.st(t.yellow),
            ));
        }
        if let Some(p) = self.lsp_note() {
            right.push(Span::styled(
                format!("{} ", truncate(&p, 30)),
                self.st(t.comment),
            ));
        }
        if let Some((name, state)) = self.penv.badge() {
            use crate::projenv::EnvState;
            let (mark, color) = match state {
                EnvState::Active => ("", t.comment),
                EnvState::Loading => ("…", t.yellow),
                EnvState::NotLoaded => ("?", t.yellow),
                EnvState::Failed => ("!", t.red),
            };
            right.push(Span::styled(format!("{name}{mark} "), self.st(color)));
        }
        let delegated = self.backend == Backend::Delegated
            || self.lsp.as_ref().and_then(lsp::LspLink::backend) == Some(Backend::Delegated);
        if delegated {
            right.push(Span::styled("EveryAI ", self.st(t.teal)));
        }
        if self.doc.size == crate::disk::SizeClass::Large {
            right.push(Span::styled("LARGE ", self.st(t.yellow)));
        }
        if let Some(s) = self.load_status() {
            right.push(Span::styled(format!("{s} "), self.st(t.yellow)));
        }
        if let skink_core::Access::ReadOnly(_) = b.access() {
            right.push(Span::styled("RO ", self.st(t.yellow)));
        }
        let format_at = right.len();
        if let Some(enc) = b.encoding().label() {
            right.push(Span::styled(format!("{enc} "), self.st(t.comment)));
        }
        right.push(Span::styled(
            format!("{} ", b.line_ending().label()),
            self.st(t.comment),
        ));
        let format_end = right.len();
        if let Some(p) = b.path() {
            let lang = self
                .doc
                .syntax
                .as_ref()
                .map_or_else(|| filetype(p), |s| s.hl.lang().name());
            right.push(Span::styled(
                format!("{} {lang} ", self.icons.file(p)),
                self.st(t.blue),
            ));
        }
        if diags.errors == 0 {
            right.push(Span::styled(
                format!("{} ", self.icons.check()),
                self.st(t.green),
            ));
        }
        let c = self.doc.editor.cursor;
        right.extend(self.pill(
            &match self.doc.editor.cursor_count() {
                1 => format!("{}:{}", c.line + 1, c.col + 1),
                n => format!("{}:{} ×{n}", c.line + 1, c.col + 1),
            },
            t.bg_dark,
            t.blue,
            t.bg_dark,
        ));
        right.push(Span::raw(" "));
        // The right side is drawn over a left side that is too long.
        let from = |i: usize| {
            let w: usize = right[i..].iter().map(|s| s.content.width()).sum();
            area.right().saturating_sub(w as u16).max(area.x)
        };
        let format = (from(format_at), from(format_end));
        hits.insert(0, (format.0, format.1, Crumb::Menu(Spot::Format)));
        hits.insert(1, (from(0), area.right(), Crumb::Menu(Spot::Server)));
        self.render_status_line(frame, area, left, right);
        self.crumb_hits = hits;
    }
}

/// Show the cursor at `(x, y)` when that cell is on screen (a 1-row
/// window has no room for the prompt line: the cursor stays hidden).
fn place_cursor(frame: &mut Frame, x: u16, y: u16) {
    let a = frame.area();
    if x < a.right() && y < a.bottom() {
        frame.set_cursor_position(Position::new(x, y));
    }
}

/// Chars `.0..*.1` of a line have a problem.
type DiagMark = (usize, usize, Severity, Vec<DiagnosticTag>);

/// A problem in the text: a curly line under it, faded when the code is
/// unused, struck through when it is deprecated.
fn problem_style(sev: Severity, tags: &[DiagnosticTag], t: &crate::theme::Theme) -> Style {
    let mut st = match (sev, tags) {
        // A hint that only fades or strikes says enough.
        (Severity::Hint, [_, ..]) => Style::new(),
        _ => Style::new()
            .add_modifier(crate::screen::CURLY)
            .underline_color(t.c(severity_color(t, sev))),
    };
    for tag in tags {
        st = match tag {
            DiagnosticTag::Unnecessary => st.fg(t.c(t.comment)),
            DiagnosticTag::Deprecated => st.add_modifier(Modifier::CROSSED_OUT),
        };
    }
    st
}

/// Chars `.0..*.1` of a line look like `.2`.
pub(crate) type StyleSpan = (usize, usize, Style);

/// The grammar's spans, the server's over them (both in order, neither
/// overlapping itself), and the problems over both.
fn layered(hl: &[StyleSpan], tokens: &[StyleSpan], problems: &[StyleSpan]) -> Vec<StyleSpan> {
    let all = || hl.iter().chain(tokens).chain(problems);
    let mut cuts: Vec<usize> = all().flat_map(|h| [h.0, h.1]).collect();
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .filter_map(|w| {
            let (a, b) = (w[0], w[1]);
            let in_order = |list: &[StyleSpan]| {
                let at = list.partition_point(|h| h.1 <= a);
                list.get(at).copied().filter(|h| h.0 <= a)
            };
            let here = [in_order(hl), in_order(tokens)].into_iter().flatten();
            let here = here.chain(problems.iter().copied().filter(|h| h.0 <= a && a < h.1));
            let style = here.map(|h| h.2).reduce(|x, y| x.patch(y))?;
            Some((a, b, style))
        })
        .collect()
}

fn severity_color(t: &crate::theme::Theme, s: Severity) -> Rgb {
    match s {
        Severity::Error => t.red,
        Severity::Warning => t.yellow,
        _ => t.cyan,
    }
}

/// `text` as spans, with the chars at `hits` (char indices) in `hit` style.
fn hit_spans(text: &str, hits: &[usize], base: Style, hit: Style) -> Vec<Span<'static>> {
    if hits.is_empty() {
        return vec![Span::styled(text.to_owned(), base)];
    }
    let mut out = Vec::new();
    let mut run = String::new();
    let mut run_hit = false;
    for (i, c) in text.chars().enumerate() {
        let h = hits.contains(&i);
        if h != run_hit && !run.is_empty() {
            out.push(Span::styled(
                std::mem::take(&mut run),
                if run_hit { hit } else { base },
            ));
        }
        run_hit = h;
        run.push(c);
    }
    if !run.is_empty() {
        out.push(Span::styled(run, if run_hit { hit } else { base }));
    }
    out
}

/// Cut `s` to at most `max` display columns, ending in `…` when cut.
pub(crate) fn truncate(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut w = 0;
    for ch in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw + 1 > max {
            break;
        }
        out.push(ch);
        w += cw;
    }
    if max > 0 {
        out.push('\u{2026}');
    }
    out
}

/// Greedy word wrap of `msg` at `width` columns, at most `max_lines` input lines.
fn wrap(msg: &str, width: usize, max_lines: usize) -> Vec<String> {
    let mut out = Vec::new();
    for raw in msg.lines().take(max_lines) {
        let mut cur = String::new();
        for word in raw.split_whitespace() {
            if !cur.is_empty() && cur.width() + 1 + word.width() > width {
                out.push(std::mem::take(&mut cur));
            }
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(word);
        }
        out.push(cur);
    }
    out
}

/// `~/...` for paths under the home directory.
/// Keep the last `max` display columns of `s`, starting with `…` when cut.
fn cut_left(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.to_owned();
    }
    let mut tail: Vec<char> = Vec::new();
    let mut w = 1; // the `…`
    for ch in s.chars().rev() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw > max {
            break;
        }
        tail.push(ch);
        w += cw;
    }
    if max == 0 {
        return String::new();
    }
    std::iter::once('\u{2026}')
        .chain(tail.into_iter().rev())
        .collect()
}

pub(crate) fn home_relative(p: &Path) -> String {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    match home
        .as_deref()
        .map(Path::new)
        .and_then(|h| p.strip_prefix(h).ok())
    {
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => p.display().to_string(),
    }
}

/// File type label for files without a highlighter.
fn filetype(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "yaml" | "yml" => "yaml",
        "md" | "markdown" => "markdown",
        "html" | "htm" => "html",
        "css" => "css",
        "c" | "h" => "c",
        "cpp" | "cc" | "hpp" => "cpp",
        _ => "text",
    }
}

/// Selected char-column range on `line`, if any (end exclusive; past the
/// end when the newline is selected too).
fn line_selection(line: usize, s: Cursor, e: Cursor, len: usize) -> Option<(usize, usize)> {
    if line < s.line || line > e.line {
        return None;
    }
    let from = if line == s.line { s.col } else { 0 };
    let to = if line == e.line { e.col } else { len + 1 };
    (from < to).then_some((from, to))
}

/// Drop the first `n` display columns of a row of spans (sideways scroll).
fn skip_cols(spans: Vec<Span<'static>>, mut n: usize) -> Vec<Span<'static>> {
    use unicode_segmentation::UnicodeSegmentation;
    let mut out = Vec::with_capacity(spans.len());
    for sp in spans {
        if n == 0 {
            out.push(sp);
            continue;
        }
        let mut rest = String::new();
        for g in sp.content.graphemes(true) {
            let w = g.width();
            if n == 0 {
                rest.push_str(g);
            } else if w <= n {
                n -= w;
            } else {
                // A wide cluster cut in half: its visible part as spaces.
                rest.push_str(&" ".repeat(w - n));
                n = 0;
            }
        }
        if !rest.is_empty() {
            out.push(Span::styled(rest, sp.style));
        }
    }
    out
}

/// Insert `span` at display column `at` of the content that follows the
/// first `skip` spans (the gutter), splitting the span it falls into.
fn insert_virtual(row: &mut Vec<Span<'static>>, skip: usize, at: usize, span: Span<'static>) {
    let mut col = 0;
    let mut i = skip;
    while i < row.len() {
        let w = row[i].content.width();
        if col + w > at {
            let cut = at - col;
            let content = row[i].content.to_string();
            let mut acc = 0;
            let byte = content
                .char_indices()
                .find(|(_, c)| {
                    let fits = acc >= cut;
                    acc += unicode_width::UnicodeWidthChar::width(*c).unwrap_or(0);
                    fits
                })
                .map_or(content.len(), |(b, _)| b);
            let style = row[i].style;
            let (a, b) = content.split_at(byte);
            row.splice(
                i..=i,
                [
                    Span::styled(a.to_owned(), style),
                    span,
                    Span::styled(b.to_owned(), style),
                ],
            );
            return;
        }
        col += w;
        i += 1;
    }
    row.push(span);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_by_display_width() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("abcdefgh", 5), "abcd\u{2026}");
        // Wide chars count double.
        assert_eq!(truncate("日本語テキスト", 5), "日本\u{2026}");
        assert_eq!(truncate("x", 0), "");
    }

    #[test]
    fn wrap_breaks_on_words() {
        assert_eq!(wrap("aa bb cc", 5, 8), ["aa bb", "cc"]);
        assert_eq!(wrap("one\ntwo", 10, 1), ["one"]);
    }
}
