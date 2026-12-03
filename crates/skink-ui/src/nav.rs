//! Jump list (back / forward over big moves), toasts, scrollbar marks.

use crate::App;
use crate::view::Diags;
use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

/// A place in a file (0-based).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub path: PathBuf,
    pub line: usize,
    pub col: usize,
}

const JUMPS_KEPT: usize = 100;

/// Where you were before jumps (definitions, results, quick open, goto).
#[derive(Debug, Default)]
pub struct JumpList {
    back: Vec<Mark>,
    forward: Vec<Mark>,
}

impl JumpList {
    /// Remember `here` before a jump; a new jump drops the forward list.
    pub fn record(&mut self, here: Mark) {
        if self
            .back
            .last()
            .is_some_and(|m| m.path == here.path && m.line == here.line)
        {
            return;
        }
        self.back.push(here);
        if self.back.len() > JUMPS_KEPT {
            self.back.remove(0);
        }
        self.forward.clear();
    }

    pub fn back(&mut self, here: Option<Mark>) -> Option<Mark> {
        let to = self.back.pop()?;
        self.forward.extend(here);
        Some(to)
    }

    pub fn forward(&mut self, here: Option<Mark>) -> Option<Mark> {
        let to = self.forward.pop()?;
        self.back.extend(here);
        Some(to)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub level: Level,
    pub until: Instant,
    pub action: ToastAction,
}

/// What a toast offers to do (Alt-Enter, or a click on it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToastAction {
    None,
    Install(Vec<crate::packages::Spec>),
}

impl ToastAction {
    fn label(&self) -> Option<String> {
        match self {
            ToastAction::None => None,
            ToastAction::Install(specs) => Some(match specs.as_slice() {
                [one] => format!("Install {one}"),
                many => format!("Install {} packages", many.len()),
            }),
        }
    }
}

const TOAST_FOR: Duration = Duration::from_secs(4);
/// Time to read an offer and take it.
const OFFER_FOR: Duration = Duration::from_secs(20);
const TOASTS_SHOWN: usize = 3;
const MESSAGES_KEPT: usize = 100;

impl App {
    fn here(&self) -> Option<Mark> {
        let c = self.doc.editor.cursor;
        self.doc.canon.clone().map(|path| Mark {
            path,
            line: c.line,
            col: c.col,
        })
    }

    /// Call before a jump so Alt-U can come back.
    pub(crate) fn record_jump(&mut self) {
        if let Some(m) = self.here() {
            self.jumps.record(m);
        }
    }

    fn go_to_mark(&mut self, m: &Mark) {
        if self.doc.canon.as_ref() != Some(&m.path) {
            self.open_path(&m.path);
        }
        self.doc.editor.goto(Some(m.line + 1), Some(m.col + 1));
        self.doc.editor.scroll_into_view();
    }

    /// Alt-U: back to where you were before the last jump.
    pub fn jump_back(&mut self) {
        let here = self.here();
        loop {
            match self.jumps.back(here.clone()) {
                Some(m) if m.path.is_file() => return self.go_to_mark(&m),
                Some(_) => continue, // deleted since
                None => {
                    self.doc.editor.message = Some("No earlier position".into());
                    return;
                }
            }
        }
    }

    /// Alt-Shift-U: forward again.
    pub fn jump_forward(&mut self) {
        let here = self.here();
        loop {
            match self.jumps.forward(here.clone()) {
                Some(m) if m.path.is_file() => return self.go_to_mark(&m),
                Some(_) => continue,
                None => {
                    self.doc.editor.message = Some("No later position".into());
                    return;
                }
            }
        }
    }

    // ---- toasts ------------------------------------------------------------

    /// A short note in the top-right corner that goes away by itself.
    pub(crate) fn toast(&mut self, level: Level, text: impl Into<String>) {
        let text = text.into();
        if self.messages.len() == MESSAGES_KEPT {
            self.messages.pop_front();
        }
        self.messages.push_back(text.clone());
        self.toasts.push(Toast {
            text,
            level,
            until: Instant::now() + TOAST_FOR,
            action: ToastAction::None,
        });
        if self.toasts.len() > TOASTS_SHOWN {
            self.toasts.remove(0);
        }
    }

    /// A toast that offers to do something.
    pub(crate) fn toast_offer(&mut self, text: impl Into<String>, action: ToastAction) {
        self.toast(Level::Info, text);
        if let Some(t) = self.toasts.last_mut() {
            t.until = Instant::now() + OFFER_FOR;
            t.action = action;
        }
    }

    /// Alt-Enter: take the newest offer on screen. False when there is none.
    pub(crate) fn take_toast_offer(&mut self) -> bool {
        match self
            .toasts
            .iter()
            .rposition(|t| t.action != ToastAction::None)
        {
            Some(i) => {
                self.run_toast(i);
                true
            }
            None => false,
        }
    }

    fn run_toast(&mut self, i: usize) {
        match self.toasts.remove(i).action {
            ToastAction::None => {}
            ToastAction::Install(specs) => self.start_install(specs),
        }
    }

    /// A press on a toast that offers something. True when it was one.
    pub(crate) fn toast_click(&mut self, at: ratatui::layout::Position) -> bool {
        let hit = self
            .toast_hits
            .iter()
            .find(|(r, _)| r.contains(at))
            .map(|h| h.1)
            .filter(|&i| i < self.toasts.len());
        if let Some(i) = hit {
            self.run_toast(i);
        }
        hit.is_some()
    }

    /// `:messages`
    pub(crate) fn show_messages(&mut self) {
        let mut text = String::from("Messages, newest last\n\n");
        if self.messages.is_empty() {
            text.push_str("  None yet.\n");
        }
        // Wrapped to the view, so nothing is cut off at the edge.
        let width = (self.areas.main.width as usize).saturating_sub(8).max(40);
        for m in &self.messages {
            text.push_str(&wrap_words(m, width));
            text.push('\n');
        }
        self.open_view("Messages", &text);
    }

    /// Time until the next toast expires.
    pub(crate) fn toast_timeout(&self) -> Option<Duration> {
        let now = Instant::now();
        self.toasts
            .iter()
            .map(|t| t.until.saturating_duration_since(now))
            .min()
    }

    pub(crate) fn expire_toasts(&mut self) {
        let now = Instant::now();
        self.toasts.retain(|t| t.until > now);
    }

    pub(crate) fn render_toasts(&mut self, frame: &mut Frame) {
        let t = self.theme;
        let area = self.areas.main;
        let mut hits = Vec::new();
        // At most two thirds of the width and one line, so a long message
        // (a script's, a server's) never hides the text under it.
        let max = (area.width.saturating_mul(2) / 3).max(40.min(area.width));
        for (i, toast) in self.toasts.iter().rev().enumerate() {
            // Display width (CJK, emoji), cut with `…` to fit; `:messages`
            // has the whole text.
            let first = toast.text.lines().next().unwrap_or("");
            let button = toast
                .action
                .label()
                .map_or_else(String::new, |l| format!(" {l} (Alt-Enter) "));
            let button_w = unicode_width::UnicodeWidthStr::width(button.as_str());
            let text = crate::view::truncate(first, usize::from(max).saturating_sub(4 + button_w));
            let width =
                (unicode_width::UnicodeWidthStr::width(text.as_str()) + 4 + button_w) as u16;
            let width = width.min(max);
            // Bottom-right, newest lowest: the top lines (where a file
            // starts, and its first line is read) stay visible.
            let Some(y) = area.bottom().checked_sub(1 + i as u16) else {
                break;
            };
            if width < 6 || y < area.y {
                break;
            }
            let r = Rect {
                x: area.right() - width,
                y,
                width,
                height: 1,
            };
            let bar = match toast.level {
                Level::Info => t.blue,
                Level::Warn => t.yellow,
                Level::Error => t.red,
            };
            frame.render_widget(Clear, r);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("\u{258c} ", Style::new().fg(t.c(bar)).bg(t.c(t.bg_popup))),
                    Span::styled(
                        format!("{text} "),
                        Style::new().fg(t.c(t.fg)).bg(t.c(t.bg_popup)),
                    ),
                    Span::styled(button, Style::new().fg(t.c(t.bg_dark)).bg(t.c(t.blue))),
                ])),
                r,
            );
            if toast.action != ToastAction::None {
                hits.push((r, self.toasts.len() - 1 - i));
            }
        }
        self.toast_hits = hits;
    }

    // ---- scrollbar marks ---------------------------------------------------

    /// Marks in the editor's last column for where diagnostics, find matches
    /// and the cursor are in the whole file.
    pub(crate) fn render_scroll_marks(
        &self,
        frame: &mut Frame,
        area: Rect,
        diags: &Diags,
        find_lines: &[usize],
    ) {
        let ed = &self.doc.editor;
        let total = ed.buffer.len_lines();
        let h = area.height as usize;
        if total <= h || area.width < 10 || h == 0 {
            return;
        }
        let t = &self.theme;
        let row = |line: usize| (line * h / total).min(h - 1);
        let mut marks: Vec<(usize, ratatui::style::Color)> = Vec::new();
        for &line in find_lines {
            marks.push((row(line), t.c(t.orange)));
        }
        for (&line, sev) in diags.severities() {
            let c = match sev {
                skink_lsp::Severity::Error => t.red,
                skink_lsp::Severity::Warning => t.yellow,
                _ => continue,
            };
            marks.push((row(line), t.c(c)));
        }
        for (line, c) in self.git_scroll_marks() {
            marks.push((row(line), t.c(c)));
        }
        marks.push((row(ed.cursor.line), t.c(t.blue)));
        let x = area.right() - 1;
        let buf = frame.buffer_mut();
        for (r, color) in marks {
            if let Some(cell) = buf.cell_mut(Position::new(x, area.y + r as u16)) {
                cell.set_symbol("\u{2590}").set_fg(color);
            }
        }
    }
}

/// Break `s` into lines of at most `width` columns, at spaces; a word longer
/// than a line (a path) is split, so nothing is ever cut off.
fn wrap_words(s: &str, width: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let mut out = String::new();
    let mut col = 0;
    for word in s.split(' ') {
        let w: usize = word.chars().map(|c| c.width().unwrap_or(0)).sum();
        if col > 0 && col + 1 + w > width {
            out.push('\n');
            col = 0;
        } else if col > 0 {
            out.push(' ');
            col += 1;
        }
        for c in word.chars() {
            let cw = c.width().unwrap_or(0);
            if col + cw > width {
                out.push('\n');
                col = 0;
            }
            out.push(c);
            col += cw;
        }
    }
    out
}

#[cfg(test)]
mod wrap_tests {
    #[test]
    fn long_messages_wrap_at_spaces_and_keep_every_word() {
        let m = "10 font files put in /very/long/path. Choose a font in your terminal's settings";
        let w = super::wrap_words(m, 30);
        assert!(w.lines().count() > 2, "{w}");
        assert!(w.lines().all(|l| l.chars().count() <= 30), "{w}");
        let p = super::wrap_words(&"x".repeat(70), 30);
        assert_eq!(p.lines().map(str::len).collect::<Vec<_>>(), [30, 30, 10]);
        assert_eq!(
            w.split_whitespace().collect::<Vec<_>>(),
            m.split_whitespace().collect::<Vec<_>>()
        );
    }
}
