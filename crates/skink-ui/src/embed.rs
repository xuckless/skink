//! `skink --embed`: the whole editor without a terminal, for a GUI (or any
//! program) that draws it. Skink reads requests from stdin and writes what
//! changed on screen to stdout, one JSON object per line. Protocol: see
//! docs/EMBEDDING.md.
//!
//! Drawing goes through ratatui as in the terminal, into [`Grid`], a backend
//! that keeps the changed cells; each frame becomes one `redraw`
//! notification of runs of text that share a style. Styles are numbered and
//! sent once.
//!
//! Stdout belongs to the protocol: on Unix it is moved to a private
//! descriptor and fd 1 points at /dev/null, so nothing else (a library, a
//! stray escape sequence) can corrupt the stream.

use crate::{App, Exit, Msg};
use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::Cell;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Size};
use ratatui::style::{Color, Modifier};
use serde_json::{Map, Value, json};
use skink_config::Key;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::Sender;
use unicode_width::UnicodeWidthStr;

/// Bumped when a message changes shape (added fields do not bump it).
pub const PROTOCOL: u32 = 1;

/// A request from the host, parsed on the reading thread.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// Keys, text, mouse, paste, focus: what a terminal would send.
    Events(Vec<Event>),
    Resize {
        width: u16,
        height: u16,
        /// One cell in pixels, for pictures.
        cell: Option<(u16, u16)>,
    },
    Appearance(crate::theme::Appearance),
    /// Run a command line (`w`, `open src/main.rs:10`, an action name).
    Command {
        id: Option<Value>,
        line: String,
    },
    Open {
        id: Option<Value>,
        path: PathBuf,
        line: Option<usize>,
        col: Option<usize>,
    },
    /// As `:qa`: asks about unsaved files first.
    Quit {
        id: Option<Value>,
    },
    /// A code tool (`skink code --help` lists them); answered when done.
    Call {
        id: Value,
        tool: String,
        args: Value,
    },
    Bad {
        id: Option<Value>,
        error: String,
    },
}

/// One line from the host.
pub fn parse(line: &str) -> Incoming {
    let v: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return Incoming::Bad {
                id: None,
                error: format!("not JSON: {e}"),
            };
        }
    };
    let id = v.get("id").cloned();
    let p = v.get("params").cloned().unwrap_or(Value::Null);
    let bad = |error: String| Incoming::Bad {
        id: id.clone(),
        error,
    };
    let num = |k: &str| p.get(k).and_then(Value::as_u64);
    let text = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_owned);
    match v.get("method").and_then(Value::as_str).unwrap_or("") {
        "key" => match (text("key"), text("text")) {
            (Some(k), _) => match key_event(&k) {
                Some(ev) => Incoming::Events(vec![Event::Key(ev)]),
                None => bad(format!("unknown key {k:?}")),
            },
            (None, Some(t)) => Incoming::Events(t.chars().map(|c| Event::Key(typed(c))).collect()),
            (None, None) => bad("key needs \"key\" or \"text\"".into()),
        },
        "mouse" => match mouse_event(&p) {
            Some(ev) => Incoming::Events(vec![Event::Mouse(ev)]),
            None => bad("mouse needs kind, x and y (and button for down/up/drag)".into()),
        },
        "paste" => Incoming::Events(vec![Event::Paste(text("text").unwrap_or_default())]),
        "focus" => {
            Incoming::Events(vec![
                match p.get("gained").and_then(Value::as_bool).unwrap_or(true) {
                    true => Event::FocusGained,
                    false => Event::FocusLost,
                },
            ])
        }
        "resize" => match (num("width"), num("height")) {
            (Some(w), Some(h)) if w > 0 && h > 0 => Incoming::Resize {
                width: w.min(u64::from(u16::MAX)) as u16,
                height: h.min(u64::from(u16::MAX)) as u16,
                cell: num("cell_width")
                    .zip(num("cell_height"))
                    .map(|(w, h)| (w.clamp(1, 1000) as u16, h.clamp(1, 1000) as u16)),
            },
            _ => bad("resize needs width and height above 0".into()),
        },
        "appearance" => Incoming::Appearance(match p.get("dark").and_then(Value::as_bool) {
            Some(false) => crate::theme::Appearance::Light,
            _ => crate::theme::Appearance::Dark,
        }),
        "command" => match text("line") {
            Some(line) => Incoming::Command { id, line },
            None => bad("command needs \"line\"".into()),
        },
        "open" => match text("path") {
            Some(path) => Incoming::Open {
                id,
                path: path.into(),
                line: num("line").map(|n| n as usize),
                col: num("col").map(|n| n as usize),
            },
            None => bad("open needs \"path\"".into()),
        },
        "quit" => Incoming::Quit { id },
        "call" => match (id.clone(), text("tool")) {
            (Some(id), Some(tool)) => Incoming::Call {
                id,
                tool,
                args: p.get("args").cloned().unwrap_or(json!({})),
            },
            (None, _) => bad("call needs an id".into()),
            (_, None) => bad("call needs \"tool\"".into()),
        },
        "" => bad("no method".into()),
        m => bad(format!("unknown method {m:?}")),
    }
}

/// `Ctrl-S`, `Alt-Shift-Up`, `F5`, `Enter`, `a`: Skink's key names.
fn key_event(name: &str) -> Option<KeyEvent> {
    let k = skink_config::parse_key(name)?;
    let code = match k.key {
        Key::Char(c) => KeyCode::Char(c),
        Key::Up => KeyCode::Up,
        Key::Down => KeyCode::Down,
        Key::Left => KeyCode::Left,
        Key::Right => KeyCode::Right,
        Key::Home => KeyCode::Home,
        Key::End => KeyCode::End,
        Key::PageUp => KeyCode::PageUp,
        Key::PageDown => KeyCode::PageDown,
        Key::Enter => KeyCode::Enter,
        Key::Tab => KeyCode::Tab,
        Key::Backspace => KeyCode::Backspace,
        Key::Delete => KeyCode::Delete,
        Key::Escape => KeyCode::Esc,
        Key::Insert => KeyCode::Insert,
        Key::BackTab => KeyCode::BackTab,
        Key::F(n) => KeyCode::F(n),
    };
    let mut mods = KeyModifiers::NONE;
    mods.set(KeyModifiers::CONTROL, k.ctrl);
    mods.set(KeyModifiers::ALT, k.alt);
    mods.set(KeyModifiers::SHIFT, k.shift || k.key == Key::BackTab);
    Some(KeyEvent::new(code, mods))
}

/// A typed character (text from an input method arrives as these).
fn typed(c: char) -> KeyEvent {
    match c {
        '\n' | '\r' => KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        '\t' => KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        c => KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
    }
}

fn mouse_event(p: &Value) -> Option<MouseEvent> {
    let s = |k: &str| p.get(k).and_then(Value::as_str);
    let button = match s("button") {
        Some("right") => Some(MouseButton::Right),
        Some("middle") => Some(MouseButton::Middle),
        Some("left") => Some(MouseButton::Left),
        _ => None,
    };
    let kind = match (s("kind")?, button) {
        ("down", Some(b)) => MouseEventKind::Down(b),
        ("up", Some(b)) => MouseEventKind::Up(b),
        ("drag", Some(b)) => MouseEventKind::Drag(b),
        ("move", _) => MouseEventKind::Moved,
        ("scroll_up", _) => MouseEventKind::ScrollUp,
        ("scroll_down", _) => MouseEventKind::ScrollDown,
        ("scroll_left", _) => MouseEventKind::ScrollLeft,
        ("scroll_right", _) => MouseEventKind::ScrollRight,
        _ => return None,
    };
    let at = |k: &str| {
        p.get(k)
            .and_then(Value::as_u64)
            .map(|n| n.min(u64::from(u16::MAX)) as u16)
    };
    let mut modifiers = KeyModifiers::NONE;
    for m in p
        .get("mods")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match m.as_str() {
            Some("ctrl") => modifiers |= KeyModifiers::CONTROL,
            Some("alt") => modifiers |= KeyModifiers::ALT,
            Some("shift") => modifiers |= KeyModifiers::SHIFT,
            _ => {}
        }
    }
    Some(MouseEvent {
        kind,
        column: at("x")?,
        row: at("y")?,
        modifiers,
    })
}

/// What ratatui drew since the last frame was sent.
#[derive(Default)]
struct Drawn {
    cells: Vec<(u16, u16, Cell)>,
    cleared: bool,
    cursor: Position,
    cursor_shown: bool,
}

/// The size the host gave. Nothing is drawn before the first `resize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Area {
    Unknown,
    Known { size: Size, cell: (u16, u16) },
}

/// A ratatui backend that keeps what was drawn for [`Embed`] to send.
pub struct Grid {
    drawn: Rc<RefCell<Drawn>>,
    area: Rc<RefCell<Area>>,
}

impl Backend for Grid {
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let mut d = self.drawn.borrow_mut();
        d.cells.extend(content.map(|(x, y, c)| (x, y, c.clone())));
        Ok(())
    }
    fn hide_cursor(&mut self) -> io::Result<()> {
        self.drawn.borrow_mut().cursor_shown = false;
        Ok(())
    }
    fn show_cursor(&mut self) -> io::Result<()> {
        self.drawn.borrow_mut().cursor_shown = true;
        Ok(())
    }
    fn get_cursor_position(&mut self) -> io::Result<Position> {
        Ok(self.drawn.borrow().cursor)
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, p: P) -> io::Result<()> {
        self.drawn.borrow_mut().cursor = p.into();
        Ok(())
    }
    fn clear(&mut self) -> io::Result<()> {
        let mut d = self.drawn.borrow_mut();
        d.cells.clear();
        d.cleared = true;
        Ok(())
    }
    fn clear_region(&mut self, _: ClearType) -> io::Result<()> {
        self.clear()
    }
    fn size(&self) -> io::Result<Size> {
        Ok(match *self.area.borrow() {
            Area::Known { size, .. } => size,
            Area::Unknown => Size::new(80, 24),
        })
    }
    fn window_size(&mut self) -> io::Result<WindowSize> {
        let (size, cell) = match *self.area.borrow() {
            Area::Known { size, cell } => (size, cell),
            Area::Unknown => (Size::new(80, 24), crate::screen::CELL_PX),
        };
        Ok(WindowSize {
            columns_rows: size,
            pixels: Size::new(
                size.width.saturating_mul(cell.0),
                size.height.saturating_mul(cell.1),
            ),
        })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A style as the host sees it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Look {
    fg: Color,
    bg: Color,
    ul: Color,
    modifier: Modifier,
}

/// Cells side by side on one row, as runs of one style.
struct Segment {
    y: u16,
    x: u16,
    /// Where the next cell would go.
    next: u16,
    runs: Vec<(String, usize)>,
}

impl Segment {
    fn json(self) -> Value {
        let runs: Vec<Value> = self.runs.into_iter().map(|(t, s)| json!([t, s])).collect();
        json!({"y": self.y, "x": self.x, "runs": runs})
    }
}

/// What the host was last told about the cursor.
#[derive(Clone, PartialEq)]
enum CursorSent {
    Nothing,
    Sent(Value),
}

/// The embedded editor's output: frames, the title and replies.
pub struct Embed<W: Write> {
    terminal: ratatui::Terminal<Grid>,
    drawn: Rc<RefCell<Drawn>>,
    area: Rc<RefCell<Area>>,
    out: W,
    looks: HashMap<Look, usize>,
    title: String,
    cursor: CursorSent,
}

impl<W: Write> Embed<W> {
    pub fn new(out: W) -> io::Result<Self> {
        let drawn = Rc::new(RefCell::new(Drawn::default()));
        let area = Rc::new(RefCell::new(Area::Unknown));
        let grid = Grid {
            drawn: Rc::clone(&drawn),
            area: Rc::clone(&area),
        };
        Ok(Embed {
            terminal: ratatui::Terminal::new(grid)?,
            drawn,
            area,
            out,
            looks: HashMap::new(),
            title: String::new(),
            cursor: CursorSent::Nothing,
        })
    }

    fn send(&mut self, v: Value) -> io::Result<()> {
        serde_json::to_writer(&mut self.out, &v)?;
        self.out.write_all(b"\n")?;
        self.out.flush()
    }

    pub fn notify(&mut self, method: &str, params: Value) -> io::Result<()> {
        self.send(json!({"method": method, "params": params}))
    }

    fn reply(&mut self, id: Option<Value>, result: Result<Value, String>) -> io::Result<()> {
        match (id, result) {
            (Some(id), Ok(r)) => self.send(json!({"id": id, "result": r})),
            (Some(id), Err(e)) => self.send(json!({"id": id, "error": {"message": e}})),
            // A notification that failed: say so once, without an id.
            (None, Err(e)) => self.notify("error", json!({"message": e})),
            (None, Ok(_)) => Ok(()),
        }
    }

    fn look_id(&mut self, cell: &Cell, new: &mut Vec<Value>) -> usize {
        let look = Look {
            fg: cell.fg,
            bg: cell.bg,
            ul: cell.underline_color,
            modifier: cell.modifier,
        };
        if let Some(&id) = self.looks.get(&look) {
            return id;
        }
        let id = self.looks.len() + 1;
        self.looks.insert(look, id);
        new.push(look_json(id, &look));
        id
    }

    /// Draw a frame and send what changed.
    pub fn draw(&mut self, app: &mut App) -> io::Result<()> {
        for (id, a) in std::mem::take(&mut app.tools.embed) {
            let r = match a {
                crate::handoff::ToolAnswer::Done { text, data } => {
                    Ok(json!({"text": text, "data": data}))
                }
                crate::handoff::ToolAnswer::Failed(e) => Err(e),
            };
            self.reply(Some(id), r)?;
        }
        if *self.area.borrow() == Area::Unknown {
            return Ok(());
        }
        self.terminal.draw(|f| app.render(f))?;
        // Pictures and links are for terminals; a GUI gets cells.
        app.extras.places.clear();
        app.extras.links.clear();
        let drawn = std::mem::take(&mut *self.drawn.borrow_mut());
        let mut styles = Vec::new();
        let mut lines: Vec<Value> = Vec::new();
        let mut seg: Option<Segment> = None;
        for (x, y, cell) in &drawn.cells {
            let id = self.look_id(cell, &mut styles);
            let sym = match cell.symbol() {
                "" => " ",
                s => s,
            };
            let w = (sym.width() as u16).max(1);
            match &mut seg {
                Some(g) if g.y == *y && g.next == *x => {
                    g.next = x + w;
                    match g.runs.last_mut() {
                        Some((t, s)) if *s == id => t.push_str(sym),
                        _ => g.runs.push((sym.to_owned(), id)),
                    }
                }
                _ => {
                    lines.extend(seg.take().map(Segment::json));
                    seg = Some(Segment {
                        y: *y,
                        x: *x,
                        next: x + w,
                        runs: vec![(sym.to_owned(), id)],
                    });
                }
            }
        }
        lines.extend(seg.take().map(Segment::json));
        let shape = match app.extras.cursor {
            crate::screen::CursorShape::Block => "block",
            crate::screen::CursorShape::Bar => "bar",
            crate::screen::CursorShape::Underline => "underline",
        };
        let cursor = json!({
            "x": drawn.cursor.x,
            "y": drawn.cursor.y,
            "shape": shape,
            "visible": drawn.cursor_shown,
        });
        let cursor_moved = self.cursor != CursorSent::Sent(cursor.clone());
        if !lines.is_empty() || drawn.cleared || cursor_moved {
            let mut p = Map::new();
            if !styles.is_empty() {
                p.insert("styles".into(), Value::Array(styles));
            }
            if drawn.cleared {
                p.insert("clear".into(), Value::Bool(true));
            }
            p.insert("lines".into(), Value::Array(lines));
            p.insert("cursor".into(), cursor.clone());
            self.notify("redraw", Value::Object(p))?;
            self.cursor = CursorSent::Sent(cursor);
        }
        let title = app.window_title();
        if title != self.title {
            self.notify("title", json!({"text": title}))?;
            self.title = title;
        }
        Ok(())
    }

    /// Act on a request that is not plain input.
    pub fn handle(&mut self, app: &mut App, msg: Incoming) -> io::Result<()> {
        match msg {
            Incoming::Events(evs) => {
                for ev in evs {
                    app.handle_event(ev);
                }
                Ok(())
            }
            Incoming::Resize {
                width,
                height,
                cell,
            } => {
                let cell = cell.unwrap_or(crate::screen::CELL_PX);
                *self.area.borrow_mut() = Area::Known {
                    size: Size::new(width, height),
                    cell,
                };
                app.cell_px = cell;
                app.handle_event(Event::Resize(width, height));
                Ok(())
            }
            Incoming::Appearance(a) => {
                app.set_appearance(a);
                Ok(())
            }
            Incoming::Command { id, line } => {
                app.doc.editor.message = None;
                app.run_command(line.trim_start_matches(':'));
                let message = app.doc.editor.message.clone();
                self.reply(id, Ok(json!({ "message": message })))
            }
            Incoming::Open {
                id,
                path,
                line,
                col,
            } => {
                let path = match path.is_absolute() {
                    true => path,
                    false => std::env::current_dir().unwrap_or_default().join(path),
                };
                app.open_also(&[skink_core::Location { path, line, col }]);
                self.reply(id, Ok(json!({})))
            }
            Incoming::Quit { id } => {
                app.run_command("qa");
                self.reply(id, Ok(json!({})))
            }
            Incoming::Call { id, tool, args } => {
                let call = crate::handoff::ToolCall {
                    token: String::new(),
                    tool,
                    args,
                    cwd: std::env::current_dir().unwrap_or_default(),
                };
                app.tool_call(call, crate::toolbox::ToolSink::Embed(id));
                Ok(())
            }
            Incoming::Bad { id, error } => self.reply(id, Err(error)),
        }
    }
}

fn color(c: Color) -> Value {
    match c {
        Color::Reset => Value::Null,
        Color::Rgb(r, g, b) => json!(format!("#{r:02x}{g:02x}{b:02x}")),
        Color::Indexed(i) => json!(i),
        Color::Black => json!(0),
        Color::Red => json!(1),
        Color::Green => json!(2),
        Color::Yellow => json!(3),
        Color::Blue => json!(4),
        Color::Magenta => json!(5),
        Color::Cyan => json!(6),
        Color::Gray => json!(7),
        Color::DarkGray => json!(8),
        Color::LightRed => json!(9),
        Color::LightGreen => json!(10),
        Color::LightYellow => json!(11),
        Color::LightBlue => json!(12),
        Color::LightMagenta => json!(13),
        Color::LightCyan => json!(14),
        Color::White => json!(15),
    }
}

fn look_json(id: usize, l: &Look) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), json!(id));
    m.insert("fg".into(), color(l.fg));
    m.insert("bg".into(), color(l.bg));
    let flags = [
        ("bold", Modifier::BOLD),
        ("dim", Modifier::DIM),
        ("italic", Modifier::ITALIC),
        ("reverse", Modifier::REVERSED),
        ("strike", Modifier::CROSSED_OUT),
        ("hidden", Modifier::HIDDEN),
    ];
    for (name, bit) in flags {
        if l.modifier.contains(bit) {
            m.insert(name.into(), Value::Bool(true));
        }
    }
    if l.modifier.contains(crate::screen::CURLY) {
        m.insert("underline".into(), json!("curly"));
    } else if l.modifier.contains(Modifier::UNDERLINED) {
        m.insert("underline".into(), json!("line"));
    }
    if l.ul != Color::Reset {
        m.insert("ul".into(), color(l.ul));
    }
    Value::Object(m)
}

/// Stdout for the protocol only (see the module notes).
fn protocol_out() -> io::Result<Box<dyn Write>> {
    #[cfg(unix)]
    {
        let fd = rustix::io::dup(io::stdout())?;
        let null = std::fs::OpenOptions::new().write(true).open("/dev/null")?;
        rustix::stdio::dup2_stdout(&null)?;
        Ok(Box::new(io::BufWriter::new(std::fs::File::from(fd))))
    }
    #[cfg(not(unix))]
    {
        Ok(Box::new(io::BufWriter::new(io::stdout())))
    }
}

/// Requests from stdin, until the host closes it.
fn read_requests(tx: Sender<Msg>) {
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            if tx.send(Msg::Embed(parse(&line))).is_err() {
                return;
            }
        }
        let _ = tx.send(Msg::InputClosed);
    });
}

/// Run the editor for a host on stdin / stdout.
pub fn run(mut app: App) -> io::Result<Exit> {
    let out = protocol_out()?;
    let (tx, rx) = std::sync::mpsc::channel::<Msg>();
    crate::start_services(&mut app, &tx, crate::Start::Embedded);
    app.osc52 = false;
    app.caps = crate::screen::Caps {
        curly: true,
        links: false,
        progress: false,
        cursor_shape: false,
        sync: false,
        status: false,
        big: false,
        graphics: crate::picture::Graphics::Blocks,
    };
    // Every chord reaches Skink: hints may offer Ctrl-Shift keys.
    app.keys_protocol = crate::hints::KeyProtocol::Kitty;
    crate::watch_signals(&tx);
    let mut embed = Embed::new(out)?;
    embed.notify(
        "ready",
        json!({"version": env!("CARGO_PKG_VERSION"), "protocol": PROTOCOL}),
    )?;
    read_requests(tx);
    let result = crate::event_loop(&mut app, &rx, &mut embed, false);
    if result.is_ok() {
        app.shutdown();
    }
    let code = match app.exit_status() {
        Exit::Done => 0,
        Exit::Cancelled => 1,
    };
    let _ = embed.notify("exit", json!({ "code": code }));
    result.map(|()| app.exit_status())
}

#[cfg(test)]
mod tests {
    use super::*;
    use skink_core::{Buffer, Editor};

    fn app(text: &str) -> App {
        let mut a = App::new(
            Editor::new(Buffer::from_text(text)),
            skink_config::Keymap::defaults(),
            skink_core::Backend::Local,
        );
        a.icons = crate::icons::IconSet::Ascii;
        a
    }

    /// The JSON lines written so far, from `from`.
    fn sent(e: &Embed<Vec<u8>>, from: usize) -> Vec<Value> {
        String::from_utf8_lossy(&e.out)
            .lines()
            .skip(from)
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// The text of every run in `redraw` messages.
    fn text_of(msgs: &[Value]) -> String {
        msgs.iter()
            .filter(|m| m["method"] == "redraw")
            .flat_map(|m| m["params"]["lines"].as_array().cloned().unwrap_or_default())
            .flat_map(|l| l["runs"].as_array().cloned().unwrap_or_default())
            .map(|r| r[0].as_str().unwrap_or("").to_owned())
            .collect()
    }

    #[test]
    fn a_host_resizes_types_and_gets_only_what_changed() {
        let mut a = app("hello embed\n");
        let mut e = Embed::new(Vec::new()).unwrap();
        // Nothing before the host says how big it is.
        e.draw(&mut a).unwrap();
        assert!(e.out.is_empty());
        let resize = parse(r#"{"method":"resize","params":{"width":60,"height":12}}"#);
        e.handle(&mut a, resize).unwrap();
        e.draw(&mut a).unwrap();
        let first = sent(&e, 0);
        let all = text_of(&first);
        assert!(all.contains("hello embed"), "{all}");
        let redraw = &first.iter().find(|m| m["method"] == "redraw").unwrap()["params"];
        assert!(redraw["styles"].as_array().is_some_and(|s| !s.is_empty()));
        assert!(redraw["cursor"]["visible"].as_bool().unwrap());
        assert!(first.iter().any(|m| m["method"] == "title"), "{first:#?}");
        // Typing sends the changed cells, not the screen; known styles are
        // not sent again.
        let n = first.len();
        e.handle(&mut a, parse(r#"{"method":"key","params":{"text":"X"}}"#))
            .unwrap();
        e.draw(&mut a).unwrap();
        let next = sent(&e, n);
        let changed = text_of(&next);
        assert!(changed.contains('X'), "{changed}");
        // The line, the gutter's dirty mark and the status line's column.
        assert!(changed.len() < 40, "only what changed: {changed:?}");
        assert_eq!(a.doc.editor.buffer.text(), "Xhello embed\n");
        // Chords by name, and a command with an answer.
        let n = sent(&e, 0).len();
        e.handle(
            &mut a,
            parse(r#"{"method":"key","params":{"key":"Ctrl-Z"}}"#),
        )
        .unwrap();
        assert_eq!(a.doc.editor.buffer.text(), "hello embed\n");
        e.handle(
            &mut a,
            parse(r#"{"id":7,"method":"command","params":{"line":"goto 1"}}"#),
        )
        .unwrap();
        let reply = sent(&e, n);
        assert_eq!(reply[0]["id"], 7, "{reply:#?}");
        // A request it does not know is answered with an error.
        e.handle(&mut a, parse(r#"{"id":"x","method":"fly"}"#))
            .unwrap();
        let last = sent(&e, 0).pop().unwrap();
        assert_eq!(last["id"], "x");
        assert!(last["error"]["message"].as_str().unwrap().contains("fly"));
    }

    #[test]
    fn mouse_and_keys_become_terminal_events() {
        assert_eq!(
            parse(r#"{"method":"key","params":{"key":"Alt-Shift-Up"}}"#),
            Incoming::Events(vec![Event::Key(KeyEvent::new(
                KeyCode::Up,
                KeyModifiers::ALT | KeyModifiers::SHIFT
            ))])
        );
        assert_eq!(
            parse(
                r#"{"method":"mouse","params":{"kind":"down","button":"right","x":3,"y":4,"mods":["ctrl"]}}"#
            ),
            Incoming::Events(vec![Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: 3,
                row: 4,
                modifiers: KeyModifiers::CONTROL,
            })])
        );
        assert!(matches!(
            parse(r#"{"method":"mouse","params":{"kind":"down","x":3,"y":4}}"#),
            Incoming::Bad { .. }
        ));
    }
}
