//! Soak test: random sessions of keys (biased toward the default bindings),
//! mouse clicks, drags and wheel turns anywhere on screen, pastes, `:`
//! commands and resizes (down to 1x1) drive the whole `App`, drawing after
//! every step. Invariants: nothing panics, every cursor stays in its buffer,
//! and a few Esc presses close any overlay.
//!
//! Sessions run in a child process whose working folder, HOME, TMPDIR and
//! XDG folders are a temp folder, with PATH and SHELL pointing nowhere and
//! no display: whatever a random click starts (a terminal, git, an agent, a
//! download) cannot reach a program, the user's files or the clipboard.
//! Unix only (Windows finds programs outside PATH).
//!
//! `cargo test -p skink-ui soak -- --ignored` runs a long version.

use super::*;
use crate::chrome_tests::{app, cmd, press, screen, temp, type_str};
use proptest::prelude::*;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use skink_config::{Key, KeySpec};

/// Set in the child process: "SESSIONS STEPS" (sessions to run, most steps
/// in one).
const CASES_VAR: &str = "SKINK_SOAK";

/// Text that trips editors and layout: wide, combining and zero-width
/// characters, tabs, CRLF, control bytes, brackets (auto-pairs), long lines.
const PIECES: &[&str] = &[
    "a",
    "Z",
    " ",
    "\n",
    "\t",
    "é",
    "e\u{301}",
    "👩\u{200d}💻",
    "漢字",
    "\r\n",
    "\u{1b}[2J",
    "(",
    "}",
    "\"",
    "fn x() {\n    1\n}\n",
    "# Title\n\n- item\n",
    "x\ny",
    "\u{200b}",
    "",
];

/// Start files (written to the project folder; one is opened).
const STARTS: &[(&str, &str)] = &[
    ("main.rs", "fn main() {\n    let x = 1;\n}\n"),
    (
        "notes.md",
        "# Notes\n\n- one\n- two\n\n```rust\nfn a() {}\n```\n",
    ),
    ("data.json", "{\"a\": [1, 2, {\"b\": null}]}\n"),
    ("crlf.txt", "a\r\nb\r\n\r\nc"),
    ("wide.txt", "👩\u{200d}💻 e\u{301} 漢字\n\ttab\n"),
    ("empty.py", ""),
];

/// `:` commands that start no program and touch nothing outside the
/// project folder (no quit, terminal, run, task, debug, git, AI, packages,
/// upgrade, setup).
const COMMANDS: &[&str] = &[
    "help",
    "help editing",
    "messages",
    "goto 3",
    "goto 999:999",
    "set softwrap",
    "set nosoftwrap",
    "set eol=crlf",
    "set indent=2",
    "set indent=tabs",
    "reindent spaces",
    "fold",
    "foldall",
    "unfoldall",
    "vsplit",
    "hsplit",
    "unsplit",
    "only",
    "zoom",
    "hidden",
    "tree",
    "tree collapse",
    "tree expand",
    "tree hide",
    "theme",
    "settings",
    "keys",
    "menu",
    "recent",
    "tab 2",
    "replace a b",
    "symbols",
    "back",
    "forward",
    "mode",
    "problems",
    "preview",
    "open",
    "open notes.md",
    "new soak/new.txt",
    "mkdir soak/dir",
    "save",
    "discard",
    "grep a",
    "stopsearch",
    "UpperCase",
    "SelectAll",
    "nextconflict",
    "extract var v",
];

/// Actions a generated key never triggers: they quit or start programs.
/// (A click on a menu entry still can; the child process has no programs.)
const DENIED: &[&str] = &[
    "Quit",
    "ToggleTerminal",
    "NewTerminal",
    "ToggleTerminalDock",
    "ToggleAgentDock",
    "AgentPanel",
    "AgentSendErrors",
    "AiPrompt",
    "RefactorThis",
    "RunTask",
    "RerunTask",
    "DebugContinue",
    "DebugPanel",
    "GitPanel",
    "StageHunk",
    "PeekHunk",
    "ToggleInlineBlame",
];

const SIZES: &[(u16, u16)] = &[
    (1, 1),
    (2, 1),
    (1, 3),
    (5, 3),
    (20, 5),
    (10, 40),
    (40, 12),
    (80, 24),
    (120, 40),
    (240, 70),
];

#[derive(Debug, Clone, Copy)]
enum Where {
    MenuBar,
    Tabs,
    Status,
    Left,
    Anywhere,
}

#[derive(Debug, Clone)]
enum Op {
    Key(KeyCode, KeyModifiers),
    /// A key of the default keymap.
    Bound(usize),
    Type(usize),
    Paste(usize),
    /// Paste `lines` lines of `width` characters.
    PasteLong(u16, u16),
    /// Mouse at a fraction (per mille) of the width, in a screen region.
    Mouse(MouseEventKind, KeyModifiers, Where, u16, u16),
    Drag(Where, u16, u16, u16, u16),
    Resize(u16, u16),
    Command(usize),
    Tick,
}

fn mods() -> impl Strategy<Value = KeyModifiers> {
    prop_oneof![
        6 => Just(KeyModifiers::NONE),
        1 => Just(KeyModifiers::SHIFT),
        2 => Just(KeyModifiers::CONTROL),
        2 => Just(KeyModifiers::ALT),
        1 => Just(KeyModifiers::CONTROL | KeyModifiers::SHIFT),
        1 => Just(KeyModifiers::ALT | KeyModifiers::SHIFT),
        1 => Just(KeyModifiers::CONTROL | KeyModifiers::ALT),
    ]
}

fn code() -> impl Strategy<Value = KeyCode> {
    prop_oneof![
        // No '/', '\\' or '~': typed paths stay inside the project folder.
        4 => prop::sample::select(&b"abcdeqrsxyzAKN1 .[-="[..]).prop_map(|c| KeyCode::Char(c as char)),
        3 => prop::sample::select(&[
            KeyCode::Enter,
            KeyCode::Tab,
            KeyCode::BackTab,
            KeyCode::Esc,
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::PageUp,
            KeyCode::PageDown,
            KeyCode::Backspace,
            KeyCode::Delete,
            KeyCode::Insert,
        ][..]),
        1 => (1u8..=12).prop_map(KeyCode::F),
    ]
}

fn place() -> impl Strategy<Value = Where> {
    prop::sample::select(
        &[
            Where::MenuBar,
            Where::Tabs,
            Where::Status,
            Where::Left,
            Where::Anywhere,
            Where::Anywhere,
        ][..],
    )
}

fn op() -> impl Strategy<Value = Op> {
    let mouse = prop::sample::select(
        &[
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Down(MouseButton::Right),
            MouseEventKind::Down(MouseButton::Middle),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::ScrollUp,
            MouseEventKind::ScrollDown,
            MouseEventKind::Moved,
            MouseEventKind::ScrollLeft,
            MouseEventKind::ScrollRight,
        ][..],
    );
    let size = prop_oneof![
        3 => prop::sample::select(SIZES),
        1 => (1u16..=300, 1u16..=100),
    ];
    prop_oneof![
        8 => (code(), mods()).prop_map(|(c, m)| Op::Key(c, m)),
        8 => (0..skink_config::DEFAULT_BINDINGS.len()).prop_map(Op::Bound),
        6 => (0..PIECES.len()).prop_map(Op::Type),
        1 => (0..PIECES.len()).prop_map(Op::Paste),
        1 => (1u16..60, 0u16..400).prop_map(|(l, w)| Op::PasteLong(l, w)),
        6 => (mouse, mods(), place(), 0u16..1000, 0u16..1000)
            .prop_map(|(k, m, w, x, y)| Op::Mouse(k, m, w, x, y)),
        1 => (place(), 0u16..1000, 0u16..1000, 0u16..1000, 0u16..1000)
            .prop_map(|(w, a, b, c, d)| Op::Drag(w, a, b, c, d)),
        2 => size.prop_map(|(w, h)| Op::Resize(w, h)),
        2 => (0..COMMANDS.len()).prop_map(Op::Command),
        1 => Just(Op::Tick),
    ]
}

fn key_event(s: KeySpec) -> KeyEvent {
    let mut m = KeyModifiers::NONE;
    m.set(KeyModifiers::CONTROL, s.ctrl);
    m.set(KeyModifiers::ALT, s.alt);
    m.set(KeyModifiers::SHIFT, s.shift);
    let code = match s.key {
        Key::Char(c) if s.shift && s.alt && !s.ctrl => KeyCode::Char(c.to_ascii_uppercase()),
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
    KeyEvent::new(code, m)
}

/// Whether the default keymap sends `ev` to an action in [`DENIED`].
fn denied(a: &App, ev: KeyEvent) -> bool {
    input::key_spec(ev)
        .and_then(|s| a.base_keymap.command(&s))
        .is_some_and(|c| c.split(['|', ',']).any(|n| DENIED.contains(&n.trim())))
}

/// A cell of a `w` x `h` screen.
fn cell(w: u16, h: u16, at: Where, fx: u16, fy: u16) -> (u16, u16) {
    let scale = |f: u16, n: u16| (u32::from(f) * u32::from(n) / 1000) as u16;
    let (x, y) = (scale(fx, w), scale(fy, h));
    match at {
        Where::MenuBar => (x, 0),
        Where::Tabs => (x, 1.min(h - 1)),
        Where::Status => (x, h - 1),
        Where::Left => (x / 8, y), // the tree
        Where::Anywhere => (x, y),
    }
}

fn mouse(a: &mut App, kind: MouseEventKind, modifiers: KeyModifiers, (column, row): (u16, u16)) {
    a.handle_event(Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers,
    }));
}

fn apply(a: &mut App, size: &mut (u16, u16), op: &Op) {
    let (w, h) = *size;
    match op {
        Op::Key(c, m) => {
            let ev = KeyEvent::new(*c, *m);
            if !denied(a, ev) {
                a.handle_event(Event::Key(ev));
            }
        }
        Op::Bound(i) => {
            let (k, _) = skink_config::DEFAULT_BINDINGS[*i];
            if let Some(ev) = skink_config::parse_key(k).map(key_event)
                && !denied(a, ev)
            {
                a.handle_event(Event::Key(ev));
            }
        }
        Op::Type(i) => PIECES[*i].chars().for_each(|c| {
            a.handle_event(Event::Key(KeyEvent::new(
                KeyCode::Char(c),
                KeyModifiers::NONE,
            )))
        }),
        Op::Paste(i) => a.handle_event(Event::Paste(PIECES[*i].to_owned())),
        Op::PasteLong(lines, width) => {
            let line = "w".repeat(usize::from(*width));
            a.handle_event(Event::Paste(vec![line; usize::from(*lines)].join("\n")));
        }
        Op::Mouse(kind, m, at, x, y) => mouse(a, *kind, *m, cell(w, h, *at, *x, *y)),
        Op::Drag(at, x0, y0, x1, y1) => {
            use MouseEventKind::{Down, Drag, Up};
            let at = |x, y| cell(w, h, *at, x, y);
            let (from, to) = (at(*x0, *y0), at(*x1, *y1));
            let mid = at(x0.midpoint(*x1), y0.midpoint(*y1));
            let left = MouseButton::Left;
            for (kind, p) in [
                (Down(left), from),
                (Drag(left), mid),
                (Drag(left), to),
                (Up(left), to),
            ] {
                mouse(a, kind, KeyModifiers::NONE, p);
            }
        }
        Op::Resize(nw, nh) => *size = (*nw, *nh),
        Op::Command(i) => cmd(a, COMMANDS[*i]),
        Op::Tick => a.on_timeout(),
    }
    a.poll_background();
}

fn check_cursors(a: &App, after: &Op) {
    for i in 0..a.tabs.len() {
        let Some(d) = a.doc_at(i) else { continue };
        let e = &d.editor;
        let b = &e.buffer;
        let c = e.cursor;
        assert!(
            c.line < b.len_lines(),
            "tab {i}: line {} of {} after {after:?}",
            c.line,
            b.len_lines()
        );
        assert!(
            c.col <= b.line_len(c.line),
            "tab {i}: col {} past line {} ({} chars) after {after:?}",
            c.col,
            c.line,
            b.line_len(c.line)
        );
        if let Some(an) = e.anchor {
            assert!(
                an.line < b.len_lines() && an.col <= b.line_len(an.line),
                "tab {i}: anchor {an:?} outside the buffer after {after:?}"
            );
        }
        for s in e.secondary() {
            assert!(
                s.head <= b.len_chars() && s.anchor.is_none_or(|x| x <= b.len_chars()),
                "tab {i}: cursor {s:?} past {} chars after {after:?}",
                b.len_chars()
            );
        }
    }
}

fn session(start: usize, tree: bool, ops: &[Op]) {
    let dir = temp("soak");
    let proj = dir.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    for (name, text) in STARTS {
        std::fs::write(proj.join(name), text).unwrap();
    }
    let mut a = app(&dir);
    if tree {
        a.set_tree_root(proj.clone(), true);
    }
    a.open_path(&proj.join(STARTS[start].0));
    let mut size = (80, 24);
    screen(&mut a, size.0, size.1);
    for op in ops {
        apply(&mut a, &mut size, op);
        if a.should_quit() {
            return; // a menu's Quit: the session is over
        }
        check_cursors(&a, op);
        screen(&mut a, size.0, size.1);
    }
    for _ in 0..4 {
        press(&mut a, KeyCode::Esc, KeyModifiers::NONE);
        screen(&mut a, size.0, size.1);
    }
    assert!(
        matches!(a.overlay, Overlay::None),
        "Esc did not close the overlay: {:?}",
        screen(&mut a, size.0, size.1)
    );
    type_str(&mut a, "ok");
    check_cursors(&a, &Op::Tick);
}

/// Run `soak_tests::child` in a sandboxed child process (see the module
/// comment) with `cases` sessions; fail with its output.
#[cfg(unix)]
fn run_isolated(cases: u32, steps: usize, deadline: std::time::Duration) {
    use std::process::{Command, Stdio};
    if std::env::var_os(CASES_VAR).is_some() {
        return; // already the child
    }
    let root = temp(&format!("soak-root-{cases}"));
    let (work, home) = (root.join("work"), root.join("home"));
    for d in [&work, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let log_path = root.join("out.txt");
    let log = std::fs::File::create(&log_path).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["soak_tests::child", "--exact", "--ignored", "--nocapture"])
        .env_clear()
        .env(CASES_VAR, format!("{cases} {steps}"))
        .env("RUST_BACKTRACE", "1")
        .env("HOME", &home)
        .env("TMPDIR", &root)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("SKINK_CONFIG_DIR", home.join("skink"))
        .env("PATH", root.join("no-programs"))
        .env("SHELL", root.join("no-shell"))
        .current_dir(&work)
        .stdin(Stdio::null())
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break Some(s);
        }
        if start.elapsed() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let out = std::fs::read_to_string(&log_path).unwrap_or_default();
    let tail: String = out
        .chars()
        .skip(out.chars().count().saturating_sub(20_000))
        .collect();
    match status {
        Some(s) if s.success() && out.contains("1 passed") => {
            let _ = std::fs::remove_dir_all(&root);
        }
        Some(s) => panic!("soak failed ({s}):\n{tail}"),
        None => panic!("soak did not finish within {deadline:?}:\n{tail}"),
    }
}

/// The sessions; only does something in the child process.
#[test]
#[ignore = "run by soak and long_soak in a sandboxed child process"]
fn child() {
    let Ok(var) = std::env::var(CASES_VAR) else {
        return;
    };
    let (cases, steps) = var.split_once(' ').expect("SESSIONS STEPS");
    let (cases, steps) = (cases.parse().unwrap(), steps.parse::<usize>().unwrap());
    let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig {
        cases,
        failure_persistence: None,
        max_shrink_time: 120_000,
        ..ProptestConfig::default()
    });
    let strat = (
        0..STARTS.len(),
        any::<bool>(),
        prop::collection::vec(op(), 1..steps),
    );
    runner
        .run(&strat, |(start, tree, ops)| {
            session(start, tree, &ops);
            Ok(())
        })
        .unwrap();
}

#[cfg(unix)]
#[test]
fn soak() {
    run_isolated(48, 100, std::time::Duration::from_secs(300));
}

#[cfg(unix)]
#[test]
#[ignore = "long run: cargo test -p skink-ui soak -- --ignored"]
fn long_soak() {
    run_isolated(2000, 200, std::time::Duration::from_secs(4 * 3600));
}
