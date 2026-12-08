//! What is written to the terminal beyond plain cells: curly underlines,
//! OSC 8 hyperlinks, the cursor's shape, progress in the taskbar or tab, and
//! synchronized output. Everything is off where the terminal is not known to
//! handle it ([`Caps`]).

use crate::picture::{self, Graphics, Part, Picture};
use crate::preview::{Image, Scale};
use crate::{App, Focus, Overlay, Tab, doc::DocKind, doctor::Terminal};
use ratatui::{
    Frame,
    backend::{Backend, ClearType, CrosstermBackend, WindowSize},
    buffer::{Buffer, Cell},
    layout::{Position, Rect, Size},
    style::{Color, Modifier, Style},
};
use std::cell::RefCell;
use std::io::{self, Stdout, Write};
use std::rc::Rc;
use std::sync::Arc;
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
    /// The program status protocol (OSC 7501): what Skink is doing, for
    /// the terminal's tabs and session list.
    pub status: bool,
    /// Kitty text sizing (OSC 66), once the terminal has shown it works.
    pub big: bool,
    pub graphics: Graphics,
}

impl Caps {
    pub fn of(t: Terminal) -> Self {
        use Terminal as T;
        // The Linux console and dumb terminals print what they do not know.
        let modern = t != T::Console;
        Caps {
            curly: !matches!(t, T::Console | T::Other | T::Apple),
            links: modern,
            progress: matches!(t, T::Ghostty | T::Rex | T::WezTerm | T::Windows),
            cursor_shape: modern,
            sync: modern,
            status: t == T::Rex,
            big: t == T::Kitty,
            graphics: match t {
                T::Kitty | T::Ghostty | T::Rex => Graphics::Kitty,
                T::WezTerm | T::ITerm => Graphics::ITerm,
                T::Foot | T::Windows | T::Konsole => Graphics::Sixel,
                T::Console => Graphics::Off,
                _ => Graphics::Blocks,
            },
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
    pub places: Vec<Place>,
}

/// Something drawn over cells: the cells under it are left alone (ratatui's
/// `skip`), so ratatui redraws them by itself once it is gone.
#[derive(Debug, Clone)]
pub struct Place {
    pub rect: Rect,
    pub what: What,
}

#[derive(Debug, Clone)]
pub enum What {
    Big {
        text: String,
        scale: Scale,
        fg: Color,
        bg: Color,
    },
    Picture {
        picture: Arc<Picture>,
        part: Part,
    },
}

impl PartialEq for What {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                What::Big {
                    text,
                    scale,
                    fg,
                    bg,
                },
                What::Big {
                    text: t,
                    scale: s,
                    fg: f,
                    bg: b,
                },
            ) => (text, scale, fg, bg) == (t, s, f, b),
            (
                What::Picture { picture, part },
                What::Picture {
                    picture: p,
                    part: q,
                },
            ) => picture.id == p.id && part == q,
            _ => false,
        }
    }
}

impl PartialEq for Place {
    fn eq(&self, other: &Self) -> bool {
        self.rect == other.rect && self.what == other.what
    }
}

impl Place {
    /// Kitty's name for the placement: one per spot on screen.
    fn number(&self) -> u32 {
        (u32::from(self.rect.y) << 12 | u32::from(self.rect.x)) + 1
    }
}

/// A cell in pixels where the terminal does not say (Windows Terminal's
/// Sixel always uses this).
pub const CELL_PX: (u16, u16) = (10, 20);

#[derive(Default)]
pub struct Pictures {
    pub store: picture::Store,
    pub files: RefCell<picture::Files>,
}

/// Ask the terminal to draw a double-width space and see whether the cursor
/// moved by two. Before the input thread starts: it reads the answer.
pub fn text_sizing_works() -> bool {
    let mut out = io::stdout();
    let asked = write!(out, "\x1b[H\x1b]66;s=2; \x07").and_then(|()| out.flush());
    let moved = asked.is_ok() && ratatui::crossterm::cursor::position().is_ok_and(|(x, _)| x == 2);
    let _ = write!(out, "\x1b[2J");
    moved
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
        self.drop_covered(frame.buffer_mut());
        self.extras.cursor = self.cursor_shape();
        self.extras.progress = self.progress();
    }

    /// How pictures are drawn here.
    pub(crate) fn graphics(&self) -> Graphics {
        match self.settings.images.as_str() {
            "kitty" => Graphics::Kitty,
            "iterm" => Graphics::ITerm,
            "sixel" => Graphics::Sixel,
            "blocks" => Graphics::Blocks,
            "off" => Graphics::Off,
            _ => self.caps.graphics,
        }
    }

    /// Larger headings and pictures of a rendered page on screen; `rows`
    /// are the lines shown.
    pub(crate) fn place_rendered(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        gutter: usize,
        rows: &[usize],
    ) {
        let Some(r) = self.rendered_preview() else {
            return;
        };
        let x = area.x + gutter as u16;
        let mut big = Vec::new();
        // Selected text has to show its selection.
        if self.doc.editor.selection().is_none() {
            for &(line, scale) in &r.big {
                let at = rows.windows(2).position(|w| w == [line, line + 1]);
                let text = self.doc.editor.buffer.line_text(line);
                let width = scale.cells(text.width()) as u16;
                if let Some(i) = at.filter(|_| x + width <= area.right()) {
                    big.push((Rect::new(x, area.y + i as u16, width, 2), text, scale));
                }
            }
        }
        let spots = r.pictures.clone();
        let buf = frame.buffer_mut();
        for (rect, text, scale) in big {
            let c = &buf[(rect.x, rect.y)];
            let (fg, bg) = (c.fg, c.bg);
            mark(buf, rect);
            self.extras.places.push(Place {
                rect,
                what: What::Big {
                    text,
                    scale,
                    fg,
                    bg,
                },
            });
        }
        for s in spots {
            let shown = s.line..s.line + usize::from(s.rows);
            let Some(first) = rows.iter().position(|l| shown.contains(l)) else {
                continue;
            };
            let count = rows.iter().filter(|l| shown.contains(l)).count() as u16;
            let left = x + s.col as u16;
            if left + s.cols > area.right() {
                continue;
            }
            let part = Part {
                cols: s.cols,
                top: (rows[first] - s.line) as u16,
                rows: count,
                all: s.rows,
            };
            let at = Position::new(left, area.y + first as u16);
            let (data, hash) = (&s.loaded.data, s.loaded.hash);
            self.draw_picture(frame, at, data, hash, part, picture::WHOLE);
        }
    }

    /// Draw an image tab.
    pub(crate) fn render_image(&mut self, frame: &mut Frame, area: Rect) {
        let Some(view) = self.image_preview() else {
            return;
        };
        let zoom = view.zoom;
        let (data, hash, size) = match &view.image {
            Image::None => return,
            Image::Failed(e) => {
                let e = e.clone();
                return self.picture_note(frame.buffer_mut(), area, &e);
            }
            Image::Read { data, hash, size } => (Arc::clone(data), *hash, *size),
        };
        if self.graphics() == Graphics::Off {
            let note = format!("{}×{} pixels (\"images\" is off)", size.0, size.1);
            return self.picture_note(frame.buffer_mut(), area, &note);
        }
        let all = picture::fit(size, self.cell_px, (area.width, area.height), zoom);
        let shown = (all.0.min(area.width), all.1.min(area.height));
        let part = |n: u16, of: u16| (u32::from(n) * 1000 / u32::from(of.max(1))) as u16;
        let at = Position::new(
            area.x + (area.width - shown.0) / 2,
            area.y + (area.height - shown.1) / 2,
        );
        let whole = Part {
            cols: shown.0,
            top: 0,
            rows: shown.1,
            all: shown.1,
        };
        let region = (part(shown.0, all.0), part(shown.1, all.1));
        self.draw_picture(frame, at, &data, hash, whole, region);
    }

    fn picture_note(&self, buf: &mut Buffer, area: Rect, note: &str) {
        let x = area.x + area.width.saturating_sub(note.width() as u16) / 2;
        let y = area.y + area.height / 2;
        let style = Style::new().fg(self.theme.c(self.theme.comment));
        if area.contains(Position::new(x, y)) {
            buf.set_stringn(x, y, note, usize::from(area.width), style);
        }
    }

    fn draw_picture(
        &mut self,
        frame: &mut Frame,
        at: Position,
        data: &Arc<Vec<u8>>,
        hash: u64,
        mut part: Part,
        region: picture::Region,
    ) {
        let graphics = self.graphics();
        if graphics == Graphics::Off {
            return;
        }
        // Sixel on the last row would scroll the screen.
        if graphics == Graphics::Sixel && at.y + part.rows >= frame.area().bottom() {
            part.rows -= 1;
        }
        let rect = Rect::new(at.x, at.y, part.cols, part.rows);
        if rect.is_empty() {
            return;
        }
        let cell = match graphics {
            Graphics::Blocks | Graphics::Off => (1, 2),
            Graphics::Kitty | Graphics::ITerm | Graphics::Sixel => self.cell_px,
        };
        let key = picture::Key {
            hash,
            px: (
                u32::from(part.cols) * u32::from(cell.0),
                u32::from(part.all) * u32::from(cell.1),
            ),
            region,
            bg: self.theme.bg,
        };
        let wake = self.wake.clone();
        let picture = match self.pictures.store.get(&key, data, wake) {
            picture::State::Ready(p) => p,
            picture::State::Loading => {
                return self.picture_note(frame.buffer_mut(), rect, "loading…");
            }
            picture::State::Failed(e) => {
                return self.picture_note(frame.buffer_mut(), rect, &e);
            }
        };
        let buf = frame.buffer_mut();
        if graphics == Graphics::Blocks {
            let img = &picture.img;
            let px = |x: u16, y: u32| {
                let i = ((y * img.w + u32::from(x)) * 4) as usize;
                self.theme
                    .c((img.data[i], img.data[i + 1], img.data[i + 2]))
            };
            for y in 0..part.rows {
                let row = u32::from(part.top + y) * 2;
                for x in 0..part.cols {
                    buf[(at.x + x, at.y + y)]
                        .set_char('▀')
                        .set_fg(px(x, row))
                        .set_bg(px(x, row + 1));
                }
            }
            return;
        }
        for p in rect.positions() {
            buf[p].set_symbol(" ");
        }
        mark(buf, rect);
        self.extras.places.push(Place {
            rect,
            what: What::Picture { picture, part },
        });
    }

    /// Leave out what something else was drawn over this frame.
    fn drop_covered(&mut self, buf: &mut Buffer) {
        self.extras.places.retain(|p| {
            let free = p.rect.positions().all(|at| buf[at].skip);
            if !free {
                for at in p.rect.positions() {
                    buf[at].set_skip(false);
                }
            }
            free
        });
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

fn mark(buf: &mut Buffer, rect: Rect) {
    for at in rect.positions() {
        buf[at].set_skip(true);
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

/// Pictures a Kitty-style terminal is left holding.
const SENT_MAX: usize = 32;

/// A heading in Kitty's larger text, two rows high.
fn write_big(
    out: &mut impl Write,
    text: &str,
    scale: Scale,
    fg: Color,
    bg: Color,
) -> io::Result<()> {
    use ratatui::crossterm::style::{SetAttribute, SetBackgroundColor, SetForegroundColor};
    use ratatui::crossterm::{queue, style::Attribute};
    queue!(
        out,
        SetForegroundColor(fg.into()),
        SetBackgroundColor(bg.into()),
        SetAttribute(Attribute::Bold)
    )?;
    let clean: Vec<char> = text.chars().filter(|c| !c.is_control()).collect();
    match scale {
        Scale::Double => {
            let s: String = clean.iter().collect();
            write!(out, "\x1b]66;s=2;{s}\x1b\\")?;
        }
        Scale::OneAndHalf => {
            for group in clean.chunks(4) {
                let s: String = group.iter().collect();
                let w = (s.width() * 3).div_ceil(4).max(1);
                write!(out, "\x1b]66;s=2:n=3:d=4:w={w};{s}\x1b\\")?;
            }
        }
    }
    queue!(out, SetAttribute(Attribute::Reset))
}

/// The terminal the editor draws on, and what it showed last.
pub struct Screen {
    terminal: ratatui::Terminal<Out>,
    caps: Caps,
    links: Vec<Link>,
    cursor: CursorShape,
    progress: Progress,
    places: Vec<Place>,
    /// Pictures a Kitty-style terminal holds.
    sent: Vec<u32>,
    area: Rect,
}

impl Screen {
    pub fn new(caps: Caps) -> io::Result<Self> {
        Ok(Screen {
            terminal: ratatui::Terminal::new(Out::new(caps))?,
            caps,
            links: Vec::new(),
            cursor: CursorShape::default(),
            progress: Progress::None,
            places: Vec::new(),
            sent: Vec::new(),
            area: Rect::default(),
        })
    }

    /// Draw a frame. The terminal shows it in one go where it can.
    pub fn draw(&mut self, app: &mut App) -> io::Result<()> {
        let caps = self.caps;
        if caps.sync {
            write!(io::stdout(), "\x1b[?2026h")?;
        }
        let area: Rect = (Position::ORIGIN, self.terminal.size()?).into();
        // A resize clears the terminal, with everything placed on it.
        if area != self.area {
            self.area = area;
            if let Ok(s) = self.terminal.backend_mut().window_size()
                && s.pixels.width > 0
                && s.columns_rows.width > 0
                && s.columns_rows.height > 0
            {
                app.cell_px = (
                    (s.pixels.width / s.columns_rows.width).max(1),
                    (s.pixels.height / s.columns_rows.height).max(1),
                );
            }
            self.forget_pictures()?;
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
        let graphics = app.graphics();
        self.show_places(std::mem::take(&mut app.extras.places), graphics)?;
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
        if caps.status {
            write!(out, "{}", app.status_reports())?;
        }
        if caps.sync {
            write!(out, "\x1b[?2026l")?;
        }
        out.flush()
    }

    /// Everything placed is gone from the terminal.
    fn forget_pictures(&mut self) -> io::Result<()> {
        self.places.clear();
        if !self.sent.is_empty() {
            self.sent.clear();
            write!(io::stdout(), "\x1b_Ga=d,d=A,q=2\x1b\\")?;
        }
        Ok(())
    }

    /// Draw what is new and take away what is gone.
    fn show_places(&mut self, new: Vec<Place>, graphics: Graphics) -> io::Result<()> {
        let old = std::mem::take(&mut self.places);
        let mut out = io::stdout();
        if old != new {
            write!(out, "\x1b7")?;
        }
        // Text over a picture does not remove it in Kitty.
        for p in old.iter().filter(|p| !new.contains(p)) {
            if let What::Picture { picture, .. } = &p.what
                && self.sent.contains(&picture.id)
            {
                let (i, n) = (picture.id, p.number());
                write!(out, "\x1b_Ga=d,d=i,q=2,i={i},p={n}\x1b\\")?;
            }
        }
        for p in new.iter().filter(|p| !old.contains(p)) {
            write!(out, "\x1b[{};{}H", p.rect.y + 1, p.rect.x + 1)?;
            match &p.what {
                What::Big {
                    text,
                    scale,
                    fg,
                    bg,
                } => write_big(&mut out, text, *scale, *fg, *bg)?,
                What::Picture { picture, part } => match graphics {
                    Graphics::Kitty => {
                        if !self.sent.contains(&picture.id) {
                            picture::kitty_send(&mut out, picture)?;
                            self.sent.push(picture.id);
                        }
                        picture::kitty_place(&mut out, picture, *part, p.number())?;
                    }
                    Graphics::ITerm => picture::iterm(&mut out, picture, *part)?,
                    Graphics::Sixel => picture::sixel(&mut out, picture, *part)?,
                    Graphics::Blocks | Graphics::Off => {}
                },
            }
        }
        if old != new {
            write!(out, "\x1b8")?;
        }
        // Free what the terminal holds and nothing shows.
        if self.sent.len() > SENT_MAX {
            let shown = |id: u32| {
                new.iter()
                    .any(|p| matches!(&p.what, What::Picture { picture, .. } if picture.id == id))
            };
            for id in self.sent.extract_if(.., |id| !shown(*id)) {
                write!(out, "\x1b_Ga=d,d=I,q=2,i={id}\x1b\\")?;
            }
        }
        self.places = new;
        Ok(())
    }

    /// Put back what outlives the alternate screen.
    pub fn close(&mut self) {
        let _ = self.forget_pictures();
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
