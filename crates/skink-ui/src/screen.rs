//! What is written to the terminal beyond plain cells: curly underlines,
//! OSC 8 hyperlinks, the cursor's shape, progress in the taskbar or tab, and
//! synchronized output. Everything is off where the terminal is not known to
//! handle it ([`Caps`]).

use crate::{App, Focus, Overlay, Tab, doc::DocKind, doctor::Terminal};
use ratatui::{
    Frame,
    backend::{Backend, ClearType, CrosstermBackend, WindowSize},
    buffer::{Buffer, Cell},
    layout::{Position, Rect, Size},
    style::{Color, Modifier},
};
use std::cell::RefCell;
use std::io::{self, Stdout, Write};
use std::rc::Rc;
use unicode_width::UnicodeWidthStr;

/// Marks a cell's underline as curly. Skink draws nothing that blinks, so
/// the blink bit is free to carry it through ratatui's cells; it is never
/// sent to the terminal.
pub const CURLY: Modifier = Modifier::UNDERLINED.union(Modifier::RAPID_BLINK);

/// What the terminal can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub curly: bool,
    pub links: bool,
    pub progress: bool,
    pub cursor_shape: bool,
    pub sync: bool,
}

impl Caps {
    pub fn of(t: Terminal) -> Self {
        use Terminal as T;
        // The Linux console and dumb terminals print what they do not know.
        let modern = t != T::Console;
        Caps {
            curly: !matches!(t, T::Console | T::Other | T::Apple),
            links: modern,
            progress: matches!(t, T::Ghostty | T::WezTerm | T::Windows),
            cursor_shape: modern,
            sync: modern,
        }
    }
}

/// Cells of one row that open `url`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub y: u16,
    pub x0: u16,
    pub x1: u16,
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorShape {
    #[default]
    Block,
    Bar,
    Underline,
}

/// What the taskbar or tab shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Progress {
    #[default]
    None,
    Busy,
    Percent(u8),
}

/// One frame's extras, rebuilt by every render.
#[derive(Debug, Clone, Default)]
pub struct Extras {
    pub links: Vec<Link>,
    pub cursor: CursorShape,
    pub progress: Progress,
}

/// A URL safe to put in an escape sequence: printable ASCII only.
pub fn safe_url(url: &str) -> Option<&str> {
    let known = ["https://", "http://", "mailto:", "file://"]
        .iter()
        .any(|s| url.starts_with(s));
    (known && url.bytes().all(|b| (0x21..0x7f).contains(&b))).then_some(url)
}

/// `path:line` as a file URL.
pub fn file_url(path: &std::path::Path, line: usize) -> String {
    let mut out = String::from("file://");
    let text = path.to_string_lossy().replace('\\', "/");
    if !text.starts_with('/') {
        out.push('/');
    }
    for b in text.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'.' | b'-' | b'_' | b'~' | b':' => {
                out.push(char::from(b));
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out.push_str(&format!("#{line}"));
    out
}

/// The `http(s)` URLs in the drawn rows of `area`.
fn urls_on_screen(buf: &Buffer, area: Rect, out: &mut Vec<Link>) {
    for y in area.top()..area.bottom() {
        let mut x = area.left();
        while x < area.right() {
            let at = |x: u16| buf[(x, y)].symbol();
            if at(x) != "h" {
                x += 1;
                continue;
            }
            let end = (x..area.right())
                .find(|&i| {
                    let s = at(i).as_bytes();
                    s.len() != 1 || !(0x21..0x7f).contains(&s[0]) || b"\"'<>`".contains(&s[0])
                })
                .unwrap_or(area.right());
            let text: String = (x..end).map(at).collect();
            let mut url = text.trim_end_matches(['.', ',', ';', ':', '!', '?', ']', '}']);
            // `(see https://x.y/z)`: the bracket is the sentence's.
            if url.ends_with(')') && !url.contains('(') {
                url = url.trim_end_matches(')');
            }
            let host = url
                .strip_prefix("https://")
                .or_else(|| url.strip_prefix("http://"));
            if host.is_some_and(|h| !h.is_empty()) {
                out.push(Link {
                    y,
                    x0: x,
                    x1: x + url.len() as u16,
                    url: url.to_owned(),
                });
                x = end;
            } else {
                x += 1;
            }
        }
    }
}

/// The percentage in a progress title ("indexing 40%").
fn percent(title: &str) -> Option<u8> {
    let head = title.split('%').next().filter(|h| h.len() < title.len())?;
    let digits: String = head
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect();
    let n: u8 = digits.chars().rev().collect::<String>().parse().ok()?;
    (n <= 100).then_some(n)
}

impl App {
    /// Fill in the frame's extras once everything is drawn.
    pub(crate) fn collect_extras(&mut self, frame: &mut Frame) {
        let panes: Vec<Rect> = self.pane_layout.rects.iter().map(|r| r.content).collect();
        for area in panes {
            let area = area.intersection(frame.area());
            urls_on_screen(frame.buffer_mut(), area, &mut self.extras.links);
        }
        if matches!(self.overlay, Overlay::None) && self.focus() == Focus::Main {
            self.terminal_links();
        } else {
            // Something is drawn over the text: the rows below may not be
            // what the links were collected from.
            self.extras.links.retain(|l| {
                (l.x0..l.x1).all(|x| {
                    frame
                        .buffer_mut()
                        .cell((x, l.y))
                        .is_some_and(|c| c.symbol() != " ")
                })
            });
        }
        self.extras.cursor = self.cursor_shape();
        self.extras.progress = self.progress();
    }

    /// `file:line` in the terminal tab on screen.
    fn terminal_links(&mut self) {
        // Over SSH these paths are not on the machine that opens them.
        if std::env::var_os("SSH_CONNECTION").is_some() {
            return;
        }
        let area = self.areas.main;
        let Some(Tab::Term(p)) = self.tabs.get(self.active) else {
            return;
        };
        let cwd = self.pane_cwd(p);
        for row in 0..area.height {
            let line = p.screen.row_text(row);
            if !line.contains(':') || !line.is_ascii() {
                continue;
            }
            let mut at = 0;
            for word in line.split_whitespace().filter(|w| w.contains(':')) {
                let Some(i) = line[at..].find(word).map(|i| at + i) else {
                    continue;
                };
                at = i + word.len();
                if let Some(j) = crate::termtools::link_in(word, &cwd) {
                    let end = (at as u16).min(area.width);
                    self.extras.links.push(Link {
                        y: area.y + row,
                        x0: area.x + i as u16,
                        x1: area.x + end,
                        url: file_url(&j.path, j.line + 1),
                    });
                }
            }
        }
    }

    fn cursor_shape(&self) -> CursorShape {
        if !matches!(
            self.overlay,
            Overlay::None | Overlay::Context(_) | Overlay::Menu(_)
        ) {
            return CursorShape::Bar; // a text field
        }
        if self.focus() == Focus::Tree {
            return CursorShape::Block;
        }
        match (self.tabs.get(self.active), &self.doc.kind) {
            // The program's own choice.
            (Some(Tab::Term(p)), _) => match p.screen.cursor.shape {
                skink_term::CursorShape::Bar => CursorShape::Bar,
                skink_term::CursorShape::Underline => CursorShape::Underline,
                skink_term::CursorShape::Block => CursorShape::Block,
            },
            (_, DocKind::Text) => CursorShape::Bar,
            _ => CursorShape::Block,
        }
    }

    fn progress(&self) -> Progress {
        if let Some(note) = self.lsp_note() {
            return percent(&note).map_or(Progress::Busy, Progress::Percent);
        }
        match self.installing() || self.ai.busy() {
            true => Progress::Busy,
            false => Progress::None,
        }
    }
}

/// Crossterm's backend, plus the extras.
pub struct Out {
    inner: CrosstermBackend<Stdout>,
    caps: Caps,
    /// This frame's links, filled in while it renders.
    pub links: Rc<RefCell<Vec<Link>>>,
}

impl Out {
    pub fn new(caps: Caps) -> Self {
        Out {
            inner: CrosstermBackend::new(io::stdout()),
            caps,
            links: Rc::default(),
        }
    }
}

/// How a run of cells is drawn.
#[derive(Clone, PartialEq)]
struct Mode {
    curly: Option<Color>,
    link: Option<String>,
}

impl Backend for Out {
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let links = Rc::clone(&self.links);
        let links = links.borrow();
        let mode_of = |x: u16, y: u16, cell: &Cell| Mode {
            curly: (self.caps.curly && cell.modifier.contains(CURLY))
                .then_some(cell.underline_color),
            link: links
                .iter()
                .find(|l| l.y == y && (l.x0..l.x1).contains(&x))
                .map(|l| l.url.clone()),
        };
        let mut run: Vec<(u16, u16, Cell)> = Vec::new();
        let mut mode = Mode {
            curly: None,
            link: None,
        };
        let inner = &mut self.inner;
        for (x, y, cell) in content {
            let m = mode_of(x, y, cell);
            if m != mode && !run.is_empty() {
                flush_run(inner, &mode, &mut run)?;
            }
            mode = m;
            let mut cell = cell.clone();
            cell.modifier.remove(Modifier::RAPID_BLINK);
            if mode.curly.is_some() {
                cell.modifier.remove(Modifier::UNDERLINED);
                cell.underline_color = Color::Reset;
            }
            run.push((x, y, cell));
        }
        flush_run(inner, &mode, &mut run)
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.inner.hide_cursor()
    }
    fn show_cursor(&mut self) -> io::Result<()> {
        self.inner.show_cursor()
    }
    fn get_cursor_position(&mut self) -> io::Result<Position> {
        self.inner.get_cursor_position()
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, p: P) -> io::Result<()> {
        self.inner.set_cursor_position(p)
    }
    fn clear(&mut self) -> io::Result<()> {
        self.inner.clear()
    }
    fn clear_region(&mut self, t: ClearType) -> io::Result<()> {
        self.inner.clear_region(t)
    }
    fn size(&self) -> io::Result<Size> {
        self.inner.size()
    }
    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.inner.window_size()
    }
    fn flush(&mut self) -> io::Result<()> {
        Backend::flush(&mut self.inner)
    }
}

/// Draw cells that share a mode. Ratatui's backend resets all attributes at
/// the end, which also ends the curly underline.
fn flush_run<W: Write>(
    out: &mut CrosstermBackend<W>,
    mode: &Mode,
    run: &mut Vec<(u16, u16, Cell)>,
) -> io::Result<()> {
    if run.is_empty() {
        return Ok(());
    }
    if let Some(url) = &mode.link {
        write!(out, "\x1b]8;;{url}\x1b\\")?;
    }
    match mode.curly {
        Some(Color::Rgb(r, g, b)) => write!(out, "\x1b[4:3m\x1b[58:2::{r}:{g}:{b}m")?,
        Some(Color::Indexed(i)) => write!(out, "\x1b[4:3m\x1b[58:5:{i}m")?,
        Some(_) => write!(out, "\x1b[4:3m")?,
        None => {}
    }
    out.draw(run.iter().map(|(x, y, c)| (*x, *y, c)))?;
    if mode.link.is_some() {
        write!(out, "\x1b]8;;\x1b\\")?;
    }
    run.clear();
    Ok(())
}

/// The terminal the editor draws on, and what it showed last.
pub struct Screen {
    terminal: ratatui::Terminal<Out>,
    caps: Caps,
    links: Vec<Link>,
    cursor: CursorShape,
    progress: Progress,
}

impl Screen {
    pub fn new(caps: Caps) -> io::Result<Self> {
        Ok(Screen {
            terminal: ratatui::Terminal::new(Out::new(caps))?,
            caps,
            links: Vec::new(),
            cursor: CursorShape::default(),
            progress: Progress::None,
        })
    }

    /// Draw a frame. The terminal shows it in one go where it can.
    pub fn draw(&mut self, app: &mut App) -> io::Result<()> {
        let caps = self.caps;
        if caps.sync {
            write!(io::stdout(), "\x1b[?2026h")?;
        }
        let shared = Rc::clone(&self.terminal.backend().links);
        let old = std::mem::take(&mut self.links);
        let done = self.terminal.draw(|f| {
            app.render(f);
            let mut links = std::mem::take(&mut app.extras.links);
            links.retain(|l| caps.links && safe_url(&l.url).is_some());
            *shared.borrow_mut() = links;
        })?;
        // Cells whose link changed while their text did not: ratatui sees
        // no difference there, so draw them again.
        let new = shared.borrow().clone();
        let changed: Vec<(u16, u16, Cell)> = old
            .iter()
            .filter(|l| !new.contains(l))
            .chain(new.iter().filter(|l| !old.contains(l)))
            .flat_map(|l| row_cells(done.buffer, l.y, l.x0, l.x1))
            .collect();
        self.links = new;
        let mut out = io::stdout();
        if !changed.is_empty() {
            write!(out, "\x1b7")?;
            let cells = changed.iter().map(|(x, y, c)| (*x, *y, c));
            self.terminal.backend_mut().draw(cells)?;
            write!(out, "\x1b8")?;
        }
        if caps.cursor_shape && self.cursor != app.extras.cursor {
            self.cursor = app.extras.cursor;
            let n = match self.cursor {
                CursorShape::Block => 2,
                CursorShape::Underline => 4,
                CursorShape::Bar => 6,
            };
            write!(out, "\x1b[{n} q")?;
        }
        if caps.progress && self.progress != app.extras.progress {
            self.progress = app.extras.progress;
            match self.progress {
                Progress::None => write!(out, "\x1b]9;4;0\x1b\\")?,
                Progress::Busy => write!(out, "\x1b]9;4;3\x1b\\")?,
                Progress::Percent(n) => write!(out, "\x1b]9;4;1;{n}\x1b\\")?,
            }
        }
        if caps.sync {
            write!(out, "\x1b[?2026l")?;
        }
        out.flush()
    }

    /// Put back what outlives the alternate screen.
    pub fn close(&mut self) {
        let mut out = io::stdout();
        if self.caps.cursor_shape {
            let _ = write!(out, "\x1b[0 q");
        }
        if self.caps.progress && self.progress != Progress::None {
            let _ = write!(out, "\x1b]9;4;0\x1b\\");
        }
        let _ = out.flush();
    }
}

/// The cells of a row stretch, without the hidden right halves of wide ones.
fn row_cells(buf: &Buffer, y: u16, x0: u16, x1: u16) -> Vec<(u16, u16, Cell)> {
    let mut out = Vec::new();
    let mut x = x0;
    while x < x1 {
        let Some(c) = buf.cell((x, y)) else { break };
        out.push((x, y, c.clone()));
        x += (c.symbol().width() as u16).max(1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_found_without_the_text_around_them() {
        let cases = [
            ("// see https://a.b/c. Next", Some("https://a.b/c")),
            ("(http://a.b/c)", Some("http://a.b/c")),
            (
                "https://en.wikipedia.org/wiki/X_(y)",
                Some("https://en.wikipedia.org/wiki/X_(y)"),
            ),
            ("\"https://a.b\" ok", Some("https://a.b")),
            ("https:// nothing", None),
            ("the http thing", None),
        ];
        for (text, want) in cases {
            let buf = Buffer::with_lines([text]);
            let mut out = Vec::new();
            urls_on_screen(&buf, *buf.area(), &mut out);
            assert_eq!(out.first().map(|l| l.url.as_str()), want, "{text}");
            if let Some(l) = out.first() {
                assert_eq!(&text[l.x0.into()..l.x1.into()], l.url);
            }
        }
    }

    #[test]
    fn only_plain_known_urls_reach_the_terminal() {
        for (url, ok) in [
            ("https://a.b/?q=1", true),
            ("https://a.b/\x1b]52;c;x\x07", false),
            ("https://a.b/é", false),
            ("javascript:x", false),
            ("other.md", false),
        ] {
            assert_eq!(safe_url(url).is_some(), ok, "{url:?}");
        }
        let url = file_url(std::path::Path::new("/a b/é.rs"), 7);
        assert_eq!(url, "file:///a%20b/%C3%A9.rs#7");
        assert!(safe_url(&url).is_some());
    }

    #[test]
    fn progress_titles_give_their_percentage() {
        for (t, want) in [
            ("rust-analyzer: indexing 40%", Some(40)),
            ("indexing 3/9", None),
            ("%", None),
            ("400%", None),
        ] {
            assert_eq!(percent(t), want, "{t}");
        }
    }

    #[test]
    fn curly_underlines_and_links_wrap_their_cells_only() {
        let mut cell = Cell::default();
        cell.set_symbol("x");
        let mut bytes = Vec::new();
        let mut out = CrosstermBackend::new(&mut bytes);
        let mode = Mode {
            curly: Some(Color::Rgb(1, 2, 3)),
            link: Some("https://a.b".into()),
        };
        flush_run(&mut out, &mode, &mut vec![(0, 0, cell)]).unwrap();
        let s = String::from_utf8(bytes).unwrap();
        let order = [
            "\x1b]8;;https://a.b",
            "\x1b[4:3m",
            "58:2::1:2:3m",
            "x",
            "\x1b[0m",
            "\x1b]8;;\x1b\\",
        ];
        let mut at = 0;
        for part in order {
            at += s[at..]
                .find(part)
                .unwrap_or_else(|| panic!("{part:?} in {s:?}"));
        }
    }
}
