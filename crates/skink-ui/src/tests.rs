use super::*;
use ratatui::{
    Terminal,
    backend::TestBackend,
    crossterm::event::{
        KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    },
};
use skink_core::Buffer;

fn app(text: &str) -> App {
    let mut a = App::new(
        Editor::new(Buffer::from_text(text)),
        Keymap::defaults(),
        Backend::Local,
    );
    a.icons = crate::icons::IconSet::Ascii; // plain text so assertions are readable
    // Row numbers in these tests count from the tab bar (the menu bar has
    // its own test).
    a.settings.menubar = false;
    a
}

fn screen(app: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.render(f)).unwrap();
    let buf = t.backend().buffer();
    (0..h)
        .map(|y| {
            (0..w)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

/// (revision, text) the live or parked doc's syntax tree was built from.
fn parsed(d: &Doc) -> Option<(u64, &str)> {
    match &d.syntax.as_ref()?.shown {
        doc::Shown::Tree { rev, text, .. } => Some((*rev, text)),
        doc::Shown::Nothing => None,
    }
}

fn press(app: &mut App, code: KeyCode, mods: KeyModifiers) {
    app.handle_key(KeyEvent::new(code, mods));
}

fn type_str(app: &mut App, s: &str) {
    for c in s.chars() {
        press(app, KeyCode::Char(c), KeyModifiers::NONE);
    }
}

#[test]
fn renders_gutter_text_and_status() {
    let mut a = app("hello\nworld");
    let s = screen(&mut a, 60, 5);
    assert!(s[0].contains("[scratch]"), "{s:?}");
    assert_eq!(s[1], " 1 hello");
    assert_eq!(s[2], " 2 world");
    assert!(s[4].contains("EDIT") && s[4].contains("1:1"), "{s:?}");
}

#[test]
fn typing_edits_and_marks_dirty() {
    let mut a = app("");
    type_str(&mut a, "hi");
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    type_str(&mut a, "x");
    let s = screen(&mut a, 40, 5);
    assert_eq!(s[1], " 1 hi");
    assert_eq!(s[2], " 2 x");
    assert!(s[0].contains("[scratch]") && s[0].contains('*'), "{s:?}");
}

#[test]
fn undo_redo_via_keys() {
    let mut a = app("");
    type_str(&mut a, "abc");
    press(&mut a, KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(a.doc.editor.buffer.text(), "");
    press(&mut a, KeyCode::Char('y'), KeyModifiers::CONTROL);
    assert_eq!(a.doc.editor.buffer.text(), "abc");
}

#[test]
fn shift_arrows_select_and_typing_replaces() {
    let mut a = app("hello");
    press(&mut a, KeyCode::Right, KeyModifiers::SHIFT);
    press(&mut a, KeyCode::Right, KeyModifiers::SHIFT);
    assert_eq!(a.doc.editor.selected_text().as_deref(), Some("he"));
    type_str(&mut a, "J");
    assert_eq!(a.doc.editor.buffer.text(), "Jllo");
}

#[test]
fn tab_indents_or_inserts_via_fallback_chain() {
    let mut a = app("x");
    press(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(a.doc.editor.buffer.text(), "\tx");
    press(&mut a, KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(a.doc.editor.buffer.text(), "x");
}

#[test]
fn quit_clean_exits_dirty_prompts() {
    let mut a = app("x");
    press(&mut a, KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert!(a.should_quit());

    let mut a = app("x");
    type_str(&mut a, "y");
    press(&mut a, KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert!(!a.should_quit());
    assert!(
        screen(&mut a, 80, 4)[3]
            .trim_start()
            .starts_with("Save changes to [scratch] before quitting? (y) save · (n) discard")
    );
    press(&mut a, KeyCode::Esc, KeyModifiers::NONE); // cancel
    assert!(!a.should_quit());
    press(&mut a, KeyCode::Char('q'), KeyModifiers::CONTROL);
    press(&mut a, KeyCode::Char('n'), KeyModifiers::NONE); // discard
    assert!(a.should_quit());
}

#[test]
fn save_as_prompt_writes_file() {
    let dir = std::env::temp_dir().join(format!("skink-ui-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("out.txt");
    let mut a = app("");
    type_str(&mut a, "data");
    press(&mut a, KeyCode::Char('s'), KeyModifiers::CONTROL); // no path: asks
    assert!(
        screen(&mut a, 80, 4)[3]
            .trim_start()
            .starts_with("Save as:")
    );
    // Typed the long way round (`x/../out.txt`, like a relative name): it
    // only canonicalises to `out.txt` once the file exists.
    std::fs::create_dir_all(dir.join("x")).unwrap();
    type_str(&mut a, dir.join("x/../out.txt").to_str().unwrap());
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "data");
    assert!(!a.doc.editor.buffer.is_dirty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn prompts_edit_in_the_middle_and_a_refilled_find_is_replaced_by_typing() {
    let mut a = app("one two three");
    press(&mut a, KeyCode::Char('e'), KeyModifiers::CONTROL);
    type_str(&mut a, "hlp");
    press(&mut a, KeyCode::Left, KeyModifiers::NONE);
    press(&mut a, KeyCode::Left, KeyModifiers::NONE);
    type_str(&mut a, "e");
    press(&mut a, KeyCode::End, KeyModifiers::NONE);
    type_str(&mut a, " x");
    press(&mut a, KeyCode::Home, KeyModifiers::NONE);
    press(&mut a, KeyCode::Delete, KeyModifiers::NONE);
    type_str(&mut a, "h");
    assert!(matches!(&a.overlay, Overlay::Prompt(p) if p.input == "help x"));
    let s = screen(&mut a, 40, 4);
    assert!(s[3].starts_with(" :help x"), "{s:?}");
    press(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    // Find remembers "two"; typing starts a new search instead of "twoth".
    press(&mut a, KeyCode::Char('f'), KeyModifiers::CONTROL);
    type_str(&mut a, "two");
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    press(&mut a, KeyCode::Char('f'), KeyModifiers::CONTROL);
    assert!(matches!(&a.overlay, Overlay::Prompt(p) if p.input == "two"));
    type_str(&mut a, "th");
    assert!(matches!(&a.overlay, Overlay::Prompt(p) if p.input == "th"));
    assert_eq!(a.doc.editor.selected_text().as_deref(), Some("th"));
}

#[test]
fn opening_a_path_that_does_not_exist_says_so() {
    let d = disk_dir("openmissing");
    let mut a = app("");
    a.run_command(&format!("open {}", d.join("new.txt").display()));
    let m = a.doc.editor.message.clone().unwrap_or_default();
    assert!(m.starts_with("New file") && m.contains("Ctrl-S"), "{m}");
    a.run_command(&format!("open {}", d.join("nope/deeper/x.txt").display()));
    let m = a.doc.editor.message.clone().unwrap_or_default();
    assert!(m.contains("neither does the folder"), "{m}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn find_prompt_selects_match() {
    let mut a = app("one two three");
    press(&mut a, KeyCode::Char('f'), KeyModifiers::CONTROL);
    type_str(&mut a, "two");
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.doc.editor.selected_text().as_deref(), Some("two"));
}

#[test]
fn goto_command_bar() {
    let mut a = app("a\nb\nc\nd");
    press(&mut a, KeyCode::Char('l'), KeyModifiers::CONTROL); // Micro: command-edit:goto
    assert!(screen(&mut a, 40, 4)[3].trim_start().starts_with(":goto"));
    type_str(&mut a, "3");
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.doc.editor.cursor.line, 2);
}

#[test]
fn page_down_scrolls() {
    let text: String = (1..=50).map(|i| format!("line{i}\n")).collect();
    let mut a = app(&text);
    let _ = screen(&mut a, 20, 12); // 10 text rows between title and status
    press(&mut a, KeyCode::PageDown, KeyModifiers::NONE);
    press(&mut a, KeyCode::PageDown, KeyModifiers::NONE);
    let s = screen(&mut a, 20, 12);
    assert!(s[10].ends_with("line19"), "{s:?}");
}

#[test]
fn release_events_are_ignored() {
    let mut a = app("x");
    let mut ev = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL);
    ev.kind = KeyEventKind::Release;
    a.handle_key(ev);
    assert!(!a.should_quit());
}

#[test]
fn horizontal_scroll_keeps_cursor_visible() {
    let mut a = app("0123456789abcdefghij");
    press(&mut a, KeyCode::End, KeyModifiers::NONE);
    let s = screen(&mut a, 13, 3); // gutter " 1 " + 10 text cols
    assert_eq!(s[1], " 1 bcdefghij");
}

#[test]
fn bracketed_paste_inserts_text() {
    let mut a = app("");
    a.handle_paste("a\r\nb");
    assert_eq!(a.doc.editor.buffer.text(), "a\nb");
}

#[test]
fn mouse_click_moves_cursor_and_wheel_scrolls() {
    let text: String = (1..=50).map(|i| format!("line{i}\n")).collect();
    let mut a = app(&text);
    let _ = screen(&mut a, 30, 12);
    let click = |kind, column, row| MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    a.handle_mouse(click(MouseEventKind::Down(MouseButton::Left), 4 + 3, 5)); // title bar offsets rows by one; gutter is 4 wide (" 51 ")
    assert_eq!((a.doc.editor.cursor.line, a.doc.editor.cursor.col), (4, 3));
    a.handle_mouse(click(MouseEventKind::ScrollDown, 5, 5));
    assert_eq!(a.doc.editor.scroll, 3);
}

#[cfg(unix)]
#[test]
fn terminal_tab_runs_a_command_and_shows_output() {
    let mut a = app("text");
    a.open_terminal(CommandSpec::new("sh").args(["-c", "printf 'pane-ok\\n'; sleep 5"]))
        .unwrap();
    assert_eq!(a.tabs.len(), 2);
    assert!(a.active_is_term());
    let _ = screen(&mut a, 60, 20); // lay out the tab
    let got = a
        .active_term()
        .unwrap()
        .term
        .wait_for(std::time::Duration::from_secs(5), |s| {
            s.text().contains("pane-ok")
        });
    assert!(got);
    let s = screen(&mut a, 60, 20);
    assert!(s.iter().any(|l| l.trim() == "pane-ok"), "{s:?}");
    assert!(s[0].contains("sh"), "tab bar shows the terminal tab: {s:?}");
    // F12 returns to the file tab; typing edits the buffer.
    press(&mut a, KeyCode::F(12), KeyModifiers::NONE);
    assert!(!a.active_is_term());
    type_str(&mut a, "X");
    assert!(a.doc.editor.buffer.text().starts_with('X'));
    // F12 again goes back to the same terminal (no second one is spawned).
    press(&mut a, KeyCode::F(12), KeyModifiers::NONE);
    assert!(a.active_is_term());
    assert_eq!(a.tabs.len(), 2);
    a.close_terminal();
    assert_eq!(a.tabs.len(), 1);
    assert!(!a.active_is_term());
}

/// A program in a terminal tab says it waits for permission (OSC 7501) and
/// how to resume it (OSC 7577, signed with the tab's own token): the tab
/// shows it, Skink passes it on, the session keeps the command, and a
/// right press in the terminal opens the terminal's menu.
#[cfg(unix)]
#[test]
fn terminal_programs_report_status_and_resume() {
    let mut a = app("");
    let script = r#"printf '\033]7501;state=blocked:kind=permission:app=claude\033\\'
body="pid=$$:time=$(date +%s):argv=bnZpbQ==,LVM="
mac=$(printf '%s:%s' "$body" "$OSC7577_TOKEN" | { sha256sum 2>/dev/null || shasum -a 256; } | cut -c1-64)
printf '\033]7577;%s:mac=%s\033\\' "$body" "$mac"
sleep 5"#;
    a.open_terminal(CommandSpec::new("sh").args(["-c", script]))
        .unwrap();
    let _ = screen(&mut a, 90, 20);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let reported = |a: &mut App| {
        let p = a.active_term().unwrap();
        !p.status.is_empty() && p.resume.held != crate::resume::Held::Nothing
    };
    while !reported(&mut a) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
        a.poll_terminals();
    }
    assert!(reported(&mut a), "both reports arrive");
    let s = screen(&mut a, 90, 20);
    assert!(s[0].contains("waiting"), "the tab says it waits: {s:?}");
    let pid = a.active_term().unwrap().term.process_id().unwrap();
    let out = a.status_reports();
    assert!(
        out.contains(&format!(
            "state=blocked:kind=permission:id=t{pid}:app=claude"
        )),
        "passed on to the outer terminal: {out:?}"
    );
    let saved = a.session_snapshot();
    assert!(
        matches!(&saved.tabs[..], [crate::session::SavedTab::Shell { resume: Some(c), .. }]
            if c.argv == ["nvim", "-S"]),
        "{saved:?}"
    );
    let m = a.areas.main;
    a.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Right),
        column: m.x + 2,
        row: m.y + 2,
        modifiers: KeyModifiers::NONE,
    });
    let Overlay::Context(c) = &a.overlay else {
        panic!("no menu");
    };
    assert_eq!(c.labels()[0], "Paste");
    a.close_terminal();
}

#[cfg(unix)]
#[test]
fn several_terminal_tabs_keep_their_own_titles() {
    let mut a = app("");
    a.open_terminal(
        CommandSpec::new("sh").args(["-c", "printf '\\033]0;first-title\\007'; sleep 5"]),
    )
    .unwrap();
    a.open_terminal(
        CommandSpec::new("sh").args(["-c", "printf '\\033]0;second-title\\007'; sleep 5"]),
    )
    .unwrap();
    for i in 1..=2 {
        let _ = screen(&mut a, 150, 10);
        let want = if i == 1 {
            "first-title"
        } else {
            "second-title"
        };
        a.switch_to(i);
        let ok = a
            .active_term()
            .unwrap()
            .term
            .wait_for(std::time::Duration::from_secs(5), |s| s.title == want);
        assert!(ok, "{want}");
    }
    let s = screen(&mut a, 150, 10);
    assert!(s[0].contains("second-title"), "{s:?}");
    a.switch_to(1);
    let s = screen(&mut a, 150, 10);
    assert!(
        s[0].contains("first-title") && s[0].contains("second-title"),
        "{s:?}"
    );
}

#[test]
fn file_tree_shows_and_opens_files() {
    let dir = std::env::temp_dir().join(format!("skink-ui-tree-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/a.txt"), "from a\n").unwrap();
    std::fs::write(dir.join(".hidden"), "").unwrap();
    let mut a = app("");
    a.set_tree_root(dir.clone(), true);
    let s = screen(&mut a, 80, 12);
    assert!(s.iter().any(|l| l.contains("Files")), "{s:?}");
    assert!(s.iter().any(|l| l.contains("src")), "{s:?}");
    assert!(s.iter().any(|l| l.contains("1 hidden items")), "{s:?}");
    assert!(s[11].contains("TREE"), "{s:?}");
    // Enter expands src, Down selects a.txt, Enter opens it in the editor.
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    press(&mut a, KeyCode::Down, KeyModifiers::NONE);
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.doc.editor.buffer.text(), "from a\n");
    let s = screen(&mut a, 80, 12);
    assert!(s[11].contains("EDIT"), "{s:?}");
    assert!(s[0].contains("a.txt"), "{s:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn opening_from_tree_adds_tabs_and_keeps_unsaved_work() {
    let dir = std::env::temp_dir().join(format!("skink-ui-tree2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    let mut a = app("");
    a.set_tree_root(dir.clone(), true);
    press(&mut a, KeyCode::F(8), KeyModifiers::NONE); // tree -> editor
    type_str(&mut a, "x");
    press(&mut a, KeyCode::F(8), KeyModifiers::NONE); // editor -> tree
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE); // open b.txt
    assert_eq!(
        a.tabs.len(),
        2,
        "a second tab, the unsaved scratch stays open"
    );
    assert_eq!(a.doc.editor.buffer.text(), "b\n");
    let s = screen(&mut a, 80, 10);
    assert!(
        s[0].contains("[scratch]") && s[0].contains("b.txt"),
        "{s:?}"
    );
    // Back to the first tab: the unsaved text is still there.
    press(&mut a, KeyCode::Char('1'), KeyModifiers::ALT);
    assert_eq!(a.doc.editor.buffer.text(), "x");
    // Opening b.txt again just selects its tab.
    a.open_path(&dir.join("b.txt"));
    assert_eq!(a.tabs.len(), 2);
    assert_eq!(a.doc.editor.buffer.text(), "b\n");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn tab_cycle_and_close() {
    let mut a = app("one");
    a.new_scratch_tab();
    type_str(&mut a, "two");
    a.new_scratch_tab();
    assert_eq!(a.tabs.len(), 3);
    press(&mut a, KeyCode::PageUp, KeyModifiers::CONTROL);
    assert_eq!(a.doc.editor.buffer.text(), "two");
    press(&mut a, KeyCode::PageDown, KeyModifiers::CONTROL);
    press(&mut a, KeyCode::PageDown, KeyModifiers::CONTROL); // wraps to the first
    assert_eq!(a.doc.editor.buffer.text(), "one");
    // Ctrl-Q closes the clean tab instead of quitting.
    press(&mut a, KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert!(!a.should_quit());
    assert_eq!(a.tabs.len(), 2);
    // Closing a dirty tab asks first.
    assert_eq!(a.doc.editor.buffer.text(), "two");
    press(&mut a, KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert!(screen(&mut a, 80, 5)[4].contains("closing"));
    press(&mut a, KeyCode::Char('n'), KeyModifiers::NONE);
    assert_eq!(a.tabs.len(), 1);
    press(&mut a, KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert!(a.should_quit(), "closing the last file tab quits");
}

fn cmd(a: &mut App, line: &str) {
    press(a, KeyCode::Char('e'), KeyModifiers::CONTROL);
    type_str(a, line);
    press(a, KeyCode::Enter, KeyModifiers::NONE);
}

#[test]
fn help_opens_as_a_tab_and_topics_filter() {
    let mut a = app("work");
    cmd(&mut a, "help");
    assert_eq!(a.tabs.len(), 2);
    assert!(a.doc.editor.buffer.is_read_only());
    let s = screen(&mut a, 100, 40);
    assert!(s[0].contains("Help"), "{s:?}");
    let text = a.doc.editor.buffer.text();
    assert!(
        text.starts_with("Help\n━") && text.contains("Alt-P"),
        "{text}"
    );
    assert!(!text.contains("##"), "rendered, not raw Markdown");
    // No line numbers or indent guides: a two-column margin.
    assert!(s[1].starts_with("  Help"), "{:?}", s[1]);
    // A topic replaces the page in the same tab; Backspace comes back.
    cmd(&mut a, "help conflict");
    assert_eq!(a.tabs.len(), 2, "one help tab");
    screen(&mut a, 100, 40);
    let t = a.doc.editor.buffer.text();
    assert!(
        t.starts_with("Git\n") && t.contains("Merge conflicts"),
        "{t}"
    );
    press(&mut a, KeyCode::Backspace, KeyModifiers::NONE);
    screen(&mut a, 100, 40);
    assert!(a.doc.editor.buffer.text().starts_with("Help\n"));
    // Tab goes to the first link, Enter follows it.
    press(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    screen(&mut a, 100, 40);
    let t = a.doc.editor.buffer.text();
    assert!(!t.starts_with("Help\n"), "followed a link: {t}");
    // Words that match nothing leave the tab alone and say so.
    cmd(&mut a, "help qqqzzzxx");
    assert!(
        a.doc
            .editor
            .message
            .as_deref()
            .is_some_and(|m| m.contains("No help for")),
        "{:?}",
        a.doc.editor.message
    );
    assert_eq!(a.tabs.len(), 2);
    // Words found on several pages list them.
    cmd(&mut a, "help terminal tab");
    screen(&mut a, 100, 40);
    assert!(
        a.doc
            .editor
            .buffer
            .text()
            .starts_with("Help for \"terminal tab\"")
    );
    // Esc closes help.
    press(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(a.tabs.len(), 1);
    assert_eq!(a.doc.editor.buffer.text(), "work");
    cmd(&mut a, "help");
    // Views are read-only: typing does not change them.
    type_str(&mut a, "zzz");
    assert!(!a.doc.editor.buffer.text().contains("zzz"));
}

#[test]
fn every_documented_command_is_wired() {
    // Each command in the table must not report "Unknown command".
    let mut a = app("x");
    for d in commands::COMMANDS {
        if matches!(
            d.name,
            "run" | "git" | "term" | "qa" | "quit" | "cq" | "reload" | "settings" | "bindings"
        ) {
            continue; // needs arguments or touches the user's config / quits
        }
        a.doc.editor.message = None;
        a.run_command(d.name);
        let m = a.doc.editor.message.clone().unwrap_or_default();
        assert!(!m.starts_with("Unknown command"), "{}: {m}", d.name);
    }
    a.run_command("nonsense");
    let msg = |a: &App| a.doc.editor.message.clone().unwrap_or_default();
    assert!(msg(&a).contains("Unknown command") && msg(&a).contains("F1"));
    // What new users type: a near name is suggested, a stray ":" and any
    // case work, a bare number is a line.
    a.run_command("upper");
    assert!(msg(&a).contains(":UpperCase"), "{}", msg(&a));
    let mut b = app("a\nb\nc\nd");
    b.run_command("3");
    assert_eq!(b.doc.editor.cursor.line, 2);
    b.run_command(":goto 2");
    assert_eq!(b.doc.editor.cursor.line, 1);
    b.run_command("GOTO 4");
    assert_eq!(b.doc.editor.cursor.line, 3);
}

#[test]
fn command_line_runs_actions_by_name_with_history_and_completion() {
    let mut a = app("abc");
    cmd(&mut a, "SelectAll");
    assert_eq!(a.doc.editor.selected_text().as_deref(), Some("abc"));
    // Tab completes a unique prefix.
    press(&mut a, KeyCode::Char('e'), KeyModifiers::CONTROL);
    type_str(&mut a, "gotoo");
    press(&mut a, KeyCode::Backspace, KeyModifiers::NONE);
    press(&mut a, KeyCode::Backspace, KeyModifiers::NONE);
    press(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    assert!(
        screen(&mut a, 60, 4)[3].contains(":goto"),
        "{:?}",
        screen(&mut a, 60, 4)
    );
    press(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    // History: Up recalls the previous line.
    press(&mut a, KeyCode::Char('e'), KeyModifiers::CONTROL);
    press(&mut a, KeyCode::Up, KeyModifiers::NONE);
    assert!(screen(&mut a, 60, 4)[3].contains("SelectAll"));
}

#[test]
fn run_output_opens_in_a_tab() {
    if cfg!(windows) {
        return;
    }
    let mut a = app("");
    cmd(&mut a, "run echo skink-out");
    assert_eq!(a.tabs.len(), 2);
    assert!(
        a.doc.editor.buffer.text().contains("running"),
        "placeholder first"
    );
    // The command runs in the background; deliver its result.
    for done in a.jobs.wait_all() {
        if let Some(i) = a.find_doc(|d| d.id == done.doc) {
            a.doc_at_mut(i)
                .unwrap()
                .replace_view(&done.title, &done.text);
        }
    }
    let t = a.doc.editor.buffer.text();
    assert!(
        t.starts_with("$ echo skink-out\n\nskink-out\n") && !t.contains("running"),
        "{t}"
    );
    assert!(screen(&mut a, 60, 6)[0].contains("$ echo skink-out"));
    // Running it again reuses the tab.
    cmd(&mut a, "run echo skink-out");
    assert_eq!(a.tabs.len(), 2);
    a.jobs.wait_all();
}

#[test]
fn conflict_commands_resolve_blocks() {
    let mut a = app("a\n<<<<<<< HEAD\nmine\n=======\nyours\n>>>>>>> b\nz\n");
    cmd(&mut a, "nextconflict");
    assert_eq!(a.doc.editor.cursor.line, 1);
    // Colors: ours/theirs rows differ from the plain background.
    let mut t = Terminal::new(TestBackend::new(40, 10)).unwrap();
    t.draw(|f| a.render(f)).unwrap();
    let buf = t.backend().buffer();
    let bg = |y: u16| buf[(10, y)].bg;
    assert_ne!(bg(3), bg(1), "ours row is tinted");
    assert_ne!(bg(5), bg(3), "theirs differs from ours");
    cmd(&mut a, "theirs");
    assert_eq!(a.doc.editor.buffer.text(), "a\nyours\nz\n");
    cmd(&mut a, "ours");
    assert!(
        a.doc
            .editor
            .message
            .as_deref()
            .is_some_and(|m| m.contains("not inside"))
    );
}

#[test]
fn quick_open_lists_tabs_and_selects() {
    let dir = std::env::temp_dir().join(format!("skink-ui-qo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/alpha.rs"), "alpha\n").unwrap();
    std::fs::write(dir.join("src/beta.rs"), "beta\n").unwrap();
    std::fs::write(dir.join("Cargo.toml"), "").unwrap();
    let mut a = app("");
    a.state_dir = None;
    a.open_path(&dir.join("src/alpha.rs"));
    press(&mut a, KeyCode::Char('p'), KeyModifiers::ALT);
    let s = screen(&mut a, 80, 20);
    assert!(s.iter().any(|l| l.contains("Quick open")), "{s:?}");
    assert!(
        s.iter()
            .any(|l| l.contains("alpha.rs") && l.contains("open")),
        "{s:?}"
    );
    type_str(&mut a, "beta");
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.doc.editor.buffer.text(), "beta\n");
    assert_eq!(a.tabs.len(), 2);
    // Esc closes it without doing anything.
    press(&mut a, KeyCode::Char('p'), KeyModifiers::ALT);
    press(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!matches!(a.overlay, Overlay::Picker(_)));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn settings_open_as_a_file_and_apply() {
    let dir = std::env::temp_dir().join(format!("skink-ui-cfg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut a = app("");
    a.config_dir = Some(dir.clone());
    a.state_dir = None;
    cmd(&mut a, "settings json");
    assert!(dir.join("settings.json").exists());
    assert!(a.doc.editor.buffer.text().contains("\"tabsize\""));
    // Edit, save, reload: the new tab size applies.
    std::fs::write(
        dir.join("settings.json"),
        "{\"tabsize\": 2, \"icons\": \"ascii\"}",
    )
    .unwrap();
    cmd(&mut a, "reload");
    assert_eq!(a.doc.editor.tab_width, 2);
    cmd(&mut a, "bindings");
    assert!(dir.join("bindings.json").exists());
    std::fs::write(dir.join("bindings.json"), "{\"Ctrl-j\": \"SelectAll\"}").unwrap();
    cmd(&mut a, "reload");
    press(&mut a, KeyCode::Char('j'), KeyModifiers::CONTROL);
    assert!(a.doc.editor.selection().is_some() || a.doc.editor.buffer.len_chars() == 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn syntax_highlighting_colors_keywords() {
    let dir = std::env::temp_dir().join(format!("skink-ui-hl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("a.rs");
    std::fs::write(&f, "fn main() { let x = \"hi\"; }\n").unwrap();
    let mut a = app("");
    a.open_path(&f);
    let mut t = Terminal::new(TestBackend::new(60, 6)).unwrap();
    t.draw(|f| a.render(f)).unwrap();
    let buf = t.backend().buffer();
    // gutter " 1 " (3 cells): `fn` starts at x = 3.
    let kw = buf[(3, 1)].fg;
    let plain = buf[(8, 1)].fg; // `main`
    let string = buf[(22, 1)].fg;
    assert_ne!(
        kw, plain,
        "keyword colored differently from the function name"
    );
    assert_ne!(string, kw);
    assert_eq!(buf[(3, 1)].symbol(), "f");
    std::fs::remove_dir_all(&dir).unwrap();
}

// ---- regressions from the review ----------------------------------------

#[cfg(unix)]
#[test]
fn keys_never_reach_a_hidden_document() {
    // Old bug: tree focus -> Esc while a terminal tab was active sent keys
    // to the (invisible) live document.
    let mut a = app("doc");
    a.open_terminal(CommandSpec::new("sh").args(["-c", "sleep 5"]))
        .unwrap();
    a.set_tree_root(std::env::temp_dir(), true);
    press(&mut a, KeyCode::Esc, KeyModifiers::NONE); // leave the tree
    type_str(&mut a, "zz");
    assert_eq!(a.doc.editor.buffer.text(), "doc");
    assert!(a.active_is_term());
}

#[test]
fn a_new_user_sees_first_steps_and_colon_works_in_the_tree() {
    let d = disk_dir("firststeps");
    let mut a = app("");
    let s = screen(&mut a, 70, 24).join("\n");
    assert!(s.contains("F1") && s.contains("All commands"), "{s}");
    assert!(s.contains("Ctrl-E") && s.contains(":help"), "{s}");
    assert!(s.contains("Alt-P") && !s.contains("Alt-Shift-P"), "{s}");
    // The palette names the same key (it used to say Alt-Shift-P).
    let quick = commands::palette_items(&a)
        .into_iter()
        .find(|i| i.label == "QuickOpen")
        .unwrap();
    assert_eq!(quick.tag, "Alt-P");
    // `:help` typed while the tree has the keys opens the command line.
    a.set_tree_root(d.clone(), true);
    assert_eq!(a.focus(), Focus::Tree);
    type_str(&mut a, ":help");
    assert!(
        matches!(&a.overlay, Overlay::Prompt(p) if p.input == "help"),
        "command line with what was typed"
    );
    press(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    // An unused letter says what the tree's keys are; nothing is typed.
    a.set_tree_root(d.clone(), true);
    type_str(&mut a, "z");
    assert!(
        a.doc
            .editor
            .message
            .as_deref()
            .unwrap()
            .starts_with("Files:")
    );
    assert_eq!(a.doc.editor.buffer.text(), "");
    // The hint goes with the first character.
    press(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    type_str(&mut a, "x");
    let s = screen(&mut a, 70, 24).join("\n");
    assert!(!s.contains("All commands"), "{s}");
    let _ = std::fs::remove_dir_all(&d);
}

#[cfg(unix)]
#[test]
fn f10_reaches_programs_in_a_terminal_but_f12_switches() {
    let mut a = app("doc");
    a.open_terminal(CommandSpec::new("sh").args(["-c", "sleep 5"]))
        .unwrap();
    press(&mut a, KeyCode::F(10), KeyModifiers::NONE); // Micro binds F10 to Quit
    assert!(!a.should_quit() && a.active_is_term());
    press(&mut a, KeyCode::F(12), KeyModifiers::NONE);
    assert!(!a.active_is_term());
}

#[cfg(unix)]
#[test]
fn terminal_status_line_is_about_the_terminal() {
    let mut a = app("x\ny\nz");
    a.doc.editor.goto(Some(3), Some(1));
    a.open_terminal(CommandSpec::new("sh").args(["-c", "sleep 5"]))
        .unwrap();
    let s = screen(&mut a, 80, 6);
    assert!(
        s[5].contains("TERM") && !s[5].contains("3:1") && !s[5].contains("LF"),
        "{s:?}"
    );
}

#[test]
fn switching_tabs_keeps_syntax_and_cursor_state() {
    let dir = std::env::temp_dir().join(format!("skink-ui-keep-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    std::fs::write(dir.join("b.rs"), "fn c() {}\n").unwrap();
    let mut a = app("");
    a.open_path(&dir.join("a.rs"));
    a.doc.editor.goto(Some(2), Some(4));
    let _ = screen(&mut a, 60, 6); // parses a.rs
    let parsed_at = parsed(&a.doc).expect("parsed").0;
    a.open_path(&dir.join("b.rs"));
    a.open_path(&dir.join("a.rs"));
    assert_eq!(
        parsed(&a.doc).map(|p| p.0),
        Some(parsed_at),
        "no reparse after a tab switch"
    );
    assert_eq!((a.doc.editor.cursor.line, a.doc.editor.cursor.col), (1, 3));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn views_are_reused_by_title() {
    let mut a = app("");
    cmd(&mut a, "help");
    cmd(&mut a, "help");
    assert_eq!(a.tabs.len(), 2);
    cmd(&mut a, "help tabs");
    assert_eq!(a.tabs.len(), 2, "help topics share the help tab");
    a.open_view("Output", "one");
    a.open_view("Output", "two");
    assert_eq!(a.tabs.len(), 3);
    assert_eq!(a.doc.editor.buffer.text(), "two");
}

#[test]
fn closing_the_active_tab_selects_its_right_neighbour() {
    let mut a = app("one");
    a.new_scratch_tab();
    type_str(&mut a, "two");
    a.new_scratch_tab();
    type_str(&mut a, "three");
    a.switch_to(1);
    a.close_tab(1);
    assert_eq!(a.tabs.len(), 2);
    assert_eq!(a.active, 1);
    assert_eq!(a.doc.editor.buffer.text(), "three");
    a.close_tab(1);
    assert_eq!(a.active, 0);
    assert_eq!(a.doc.editor.buffer.text(), "one");
}

#[test]
fn closing_the_last_document_keeps_running_terminals() {
    let mut a = app("one");
    a.open_terminal(CommandSpec::new("sh").args(["-c", "sleep 5"]))
        .unwrap();
    a.switch_to(0);
    a.close_tab(0);
    assert!(!a.quit, "closing the file must not kill the terminal");
    assert_eq!(a.tabs.len(), 2);
    assert!(a.active_is_term());
    assert_eq!(a.doc.editor.buffer.text(), "");
    // The empty scratch left behind does not quit either.
    a.close_tab(0);
    assert!(!a.quit);
    assert_eq!(a.tabs.len(), 2);
    // Without terminals, closing the last document still quits.
    a.close_terminal();
    a.close_tab(0);
    assert!(a.quit);
}

#[test]
fn save_on_close_asks_for_a_name_then_closes() {
    let dir = std::env::temp_dir().join(format!("skink-ui-saveclose-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut a = app("keep");
    a.new_scratch_tab();
    type_str(&mut a, "new text");
    press(&mut a, KeyCode::Char('q'), KeyModifiers::CONTROL);
    press(&mut a, KeyCode::Char('y'), KeyModifiers::NONE);
    let target = dir.join("saved.txt");
    type_str(&mut a, target.to_str().unwrap());
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "new text");
    assert_eq!(a.tabs.len(), 1, "the tab closed after saving");
    assert_eq!(a.doc.editor.buffer.text(), "keep");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn reload_drops_removed_user_bindings() {
    let dir = std::env::temp_dir().join(format!("skink-ui-rebind-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut a = app("abc");
    a.config_dir = Some(dir.clone());
    a.state_dir = None;
    std::fs::write(dir.join("bindings.json"), r#"{"Ctrl-a": "CursorEnd"}"#).unwrap();
    cmd(&mut a, "reload");
    press(&mut a, KeyCode::Char('a'), KeyModifiers::CONTROL);
    assert!(a.doc.editor.selection().is_none(), "override active");
    assert!(commands_help(&mut a).contains("CursorEnd (bindings.json)"));
    std::fs::write(dir.join("bindings.json"), "{}").unwrap();
    cmd(&mut a, "reload");
    a.switch_to(0);
    press(&mut a, KeyCode::Char('a'), KeyModifiers::CONTROL);
    assert!(
        a.doc.editor.selection().is_some(),
        "default SelectAll is back"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

fn commands_help(a: &mut App) -> String {
    cmd(a, "help key bindings");
    screen(a, 140, 40);
    a.doc.editor.buffer.text()
}

#[test]
fn project_root_prefers_the_repository_over_a_member_crate() {
    let d = std::env::temp_dir().join(format!("skink-ui-root-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join(".git")).unwrap();
    std::fs::create_dir_all(d.join("crates/a/src")).unwrap();
    std::fs::write(d.join("crates/a/Cargo.toml"), "").unwrap();
    assert_eq!(find_project_root(&d.join("crates/a/src")), d);
    // Without git, the nearest manifest wins.
    std::fs::remove_dir_all(d.join(".git")).unwrap();
    assert_eq!(
        find_project_root(&d.join("crates/a/src")),
        d.join("crates/a")
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn chords_work_while_the_tree_has_focus() {
    // Regression: after `skink .` the tree swallowed Ctrl-E / Ctrl-Q, so the
    // command line could not be opened and the editor could not be quit.
    let mut a = app("doc");
    a.set_tree_root(std::env::temp_dir(), true);
    assert!(a.focus() == Focus::Tree);
    press(&mut a, KeyCode::Char('e'), KeyModifiers::CONTROL);
    assert!(
        matches!(a.overlay, Overlay::Prompt(_)),
        "Ctrl-E opens the command line from the tree"
    );
    press(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    // Plain letters still belong to the tree, not the document.
    type_str(&mut a, "zz");
    assert_eq!(a.doc.editor.buffer.text(), "doc");
    press(&mut a, KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert!(a.should_quit());
}

#[test]
fn background_tabs_drop_their_parse_tree() {
    let dir = std::env::temp_dir().join(format!("skink-ui-park-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (a_rs, b_rs) = (dir.join("a.rs"), dir.join("b.rs"));
    std::fs::write(&a_rs, "fn a() {}\n".repeat(8000)).unwrap(); // 80 KB: big enough to park
    std::fs::write(&b_rs, "fn b() {}\n").unwrap();
    let mut a = app("");
    a.open_path(&a_rs);
    screen(&mut a, 60, 10); // parses a.rs
    assert!(parsed(&a.doc).is_some());
    let first = a.active;
    a.open_path(&b_rs);
    screen(&mut a, 60, 10);
    let parked = a.doc_at(first).unwrap();
    assert!(parsed(parked).is_none(), "tree and text dropped");
    // Switching back re-parses and colours again.
    a.switch_to(first);
    screen(&mut a, 60, 10);
    assert!(parsed(&a.doc).unwrap().1.contains("fn a"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn tree_creates_nested_file_opens_it_and_ctrl_b_hides_the_sidebar() {
    let dir = std::env::temp_dir().join(format!("skink-ui-new-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut a = app("");
    a.set_tree_root(dir.clone(), true);
    press(&mut a, KeyCode::Char('a'), KeyModifiers::NONE);
    type_str(&mut a, "src/new.rs");
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let made = doc::canonical(&dir.join("src/new.rs"));
    assert!(made.is_file());
    assert_eq!(
        a.doc.canon.as_deref(),
        Some(made.as_path()),
        "new file is the live tab"
    );
    assert_eq!(a.tree().unwrap().selected_node().unwrap().name, "new.rs");
    press(&mut a, KeyCode::Char('b'), KeyModifiers::CONTROL);
    assert_eq!(a.sidebar_view(), Some(SidebarView::Hidden));
    assert!(!screen(&mut a, 80, 8).iter().any(|l| l.contains("Files")));
    press(&mut a, KeyCode::Char('b'), KeyModifiers::CONTROL);
    assert_eq!(a.sidebar_view(), Some(SidebarView::Shown));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn shift_wheel_scrolls_sideways_until_the_cursor_moves() {
    let long = format!("{}END\nshort", "x".repeat(100));
    let mut a = app(&long);
    let _ = screen(&mut a, 40, 4);
    let wheel = |a: &mut App, kind| {
        a.handle_mouse(MouseEvent {
            kind,
            column: 20,
            row: 1,
            modifiers: KeyModifiers::SHIFT,
        })
    };
    for _ in 0..20 {
        wheel(&mut a, MouseEventKind::ScrollDown);
    }
    let s = screen(&mut a, 40, 4);
    assert!(s.iter().any(|l| l.contains("END")), "{s:?}");
    assert_eq!(a.doc.editor.cursor.col, 0, "cursor did not move");
    // Clamped to the longest visible line, not unbounded.
    assert!(a.doc.hview.offset <= 103);
    // Moving the cursor brings the view back to it.
    press(&mut a, KeyCode::Right, KeyModifiers::NONE);
    let s = screen(&mut a, 40, 4);
    assert!(!s.iter().any(|l| l.contains("END")), "{s:?}");
}

#[test]
fn matching_bracket_skips_strings_with_syntax_and_counts_without() {
    let dir = std::env::temp_dir().join(format!("skink-ui-br-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let rs = dir.join("a.rs");
    std::fs::write(&rs, "fn a() { let s = \"}\"; }\n").unwrap();
    let mut a = app("");
    a.open_path(&rs);
    let _ = screen(&mut a, 60, 6); // parse
    a.doc.editor.goto(Some(1), Some(8)); // on '{'
    press(&mut a, KeyCode::Char(']'), KeyModifiers::CONTROL);
    assert_eq!(
        a.doc.editor.cursor.col, 22,
        "tree ignores the '}}' in the string"
    );
    // Plain text: counting, cursor just after the closing bracket.
    let mut b = app("(a [b] c)");
    b.doc.editor.goto(Some(1), Some(10));
    press(&mut b, KeyCode::Char(']'), KeyModifiers::CONTROL);
    assert_eq!(b.doc.editor.cursor.col, 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn extra_cursors_are_drawn_and_typing_reaches_them() {
    let mut a = app("ab\ncd");
    a.doc.editor.toggle_cursor_at(1, 0); // Alt-click on line 2
    type_str(&mut a, "x");
    assert_eq!(a.doc.editor.buffer.text(), "xab\nxcd");
    let mut t = Terminal::new(TestBackend::new(40, 6)).unwrap();
    t.draw(|f| a.render(f)).unwrap();
    // One extra cursor block besides the terminal cursor.
    let reversed = t
        .backend()
        .buffer()
        .content()
        .iter()
        .filter(|c| c.modifier.contains(ratatui::style::Modifier::REVERSED))
        .count();
    assert_eq!(reversed, 1);
    assert!(screen(&mut a, 40, 6).iter().any(|l| l.contains("×2")));
}

#[test]
fn find_bar_searches_live_counts_and_esc_returns() {
    let mut a = app("one two\ntwo three\nTwo");
    a.doc.editor.goto(Some(1), Some(5));
    press(&mut a, KeyCode::Char('f'), KeyModifiers::CONTROL);
    type_str(&mut a, "two");
    // Smart case: "two" also matches "Two"; the first match after the cursor.
    assert_eq!(a.doc.editor.selected_text().as_deref(), Some("two"));
    assert_eq!(a.doc.editor.message.as_deref(), Some("1 of 3"));
    press(&mut a, KeyCode::Char('c'), KeyModifiers::ALT); // case-sensitive
    assert_eq!(a.doc.editor.message.as_deref(), Some("1 of 2"));
    press(&mut a, KeyCode::Char('r'), KeyModifiers::ALT); // regex
    type_str(&mut a, "+");
    assert_eq!(a.doc.editor.message.as_deref(), Some("1 of 2"));
    press(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(a.doc.editor.selection(), None);
    assert_eq!((a.doc.editor.cursor.line, a.doc.editor.cursor.col), (0, 4));
}

fn disk_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("skink-disk-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Make sure the next write gets a different mtime on coarse filesystems.
fn touch_later(p: &Path, text: &str) {
    std::thread::sleep(std::time::Duration::from_millis(15));
    std::fs::write(p, text).unwrap();
}

#[test]
fn external_changes_reload_clean_files_and_ask_for_dirty_ones() {
    let d = disk_dir("watch");
    let f = d.join("a.txt");
    std::fs::write(&f, "one\n").unwrap();
    let mut a = app("");
    a.open_path(&f);
    touch_later(&f, "two\n");
    a.check_disk(true);
    assert_eq!(a.doc.editor.buffer.text(), "two\n", "clean buffer reloads");
    assert!(!a.doc.editor.buffer.is_dirty());

    type_str(&mut a, "X");
    touch_later(&f, "three\n");
    a.check_disk(true);
    assert!(
        matches!(&a.overlay, Overlay::Prompt(p) if p.kind == crate::prompt::PromptKind::Choice(crate::prompt::Choice::DiskChanged)),
        "dirty buffer asks"
    );
    press(&mut a, KeyCode::Char('t'), KeyModifiers::NONE);
    assert_eq!(a.doc.editor.buffer.text(), "three\n");
    press(&mut a, KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(
        a.doc.editor.buffer.text(),
        "Xtwo\n",
        "taking the disk version is undoable"
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn save_asks_before_overwriting_a_file_changed_on_disk() {
    let d = disk_dir("overwrite");
    let f = d.join("a.txt");
    std::fs::write(&f, "one\n").unwrap();
    let mut a = app("");
    a.open_path(&f);
    type_str(&mut a, "X");
    touch_later(&f, "theirs\n");
    press(&mut a, KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert_eq!(
        std::fs::read_to_string(&f).unwrap(),
        "theirs\n",
        "not written yet"
    );
    press(&mut a, KeyCode::Char('y'), KeyModifiers::NONE);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "Xone\n");
    assert!(!a.doc.editor.buffer.is_dirty());
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn crash_backup_is_offered_for_the_file_named_at_launch() {
    // v1.0 finding: `skink FILE` builds its first editor directly, so the
    // backup a killed instance left behind was never offered.
    let d = disk_dir("launch-backup");
    let f = d.join("a.txt");
    std::fs::write(&f, "saved\n").unwrap();
    let mut a = app("");
    a.state_dir = Some(d.join("state"));
    a.open_path(&f);
    type_str(&mut a, "unsaved ");
    a.write_backups();
    drop(a); // SIGKILL

    let mut b = App::new(
        Editor::new(Buffer::open(&f).unwrap()),
        Keymap::defaults(),
        Backend::Local,
    );
    b.state_dir = Some(d.join("state"));
    b.set_launch(crate::lean::LaunchMode::Project);
    b.restore_unsaved();
    b.launched_with_file();
    // v1.1: back without asking, unsaved, with one toast.
    assert!(!matches!(&b.overlay, Overlay::Prompt(_)));
    assert_eq!(b.doc.editor.buffer.text(), "unsaved saved\n");
    assert!(b.doc.editor.buffer.is_dirty());
    assert!(
        b.messages
            .iter()
            .any(|m| m.starts_with("Restored 1 unsaved file"))
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn unsaved_files_come_back_by_themselves_and_never_overwrite_the_disk() {
    let d = disk_dir("restore-all");
    let (f, g, h) = (d.join("a.txt"), d.join("b.txt"), d.join("c.txt"));
    std::fs::write(&f, "a\n").unwrap();
    std::fs::write(&g, "b\n").unwrap();
    std::fs::write(&h, "c\n").unwrap();
    let mut a = app("");
    a.state_dir = Some(d.join("state"));
    a.open_path(&f);
    type_str(&mut a, "1");
    a.open_path(&g);
    type_str(&mut a, "2");
    a.write_backups();
    // A second Skink running at the same time must not take a live one's
    // edits.
    let mut live = app("");
    live.state_dir = Some(d.join("state"));
    live.restore_unsaved();
    assert!(live.restored.is_empty() && live.find_doc(|x| x.canon.is_some()).is_none());
    assert!(!live.messages.iter().any(|m| m.starts_with("Restored")));
    drop(a); // SIGKILL
    // Meanwhile someone else edits b.txt on disk.
    std::fs::write(&g, "theirs\n").unwrap();

    let mut b = app("");
    b.state_dir = Some(d.join("state"));
    b.open_path(&h);
    b.restore_unsaved();
    assert!(
        b.doc.canon.as_deref() == Some(&*crate::doc::canonical(&h)),
        "the tab in front stays"
    );
    let fa = b
        .find_doc(|x| x.canon == Some(crate::doc::canonical(&f)))
        .unwrap();
    let fb = b
        .find_doc(|x| x.canon == Some(crate::doc::canonical(&g)))
        .unwrap();
    let (da, db) = (b.doc_at(fa).unwrap(), b.doc_at(fb).unwrap());
    assert_eq!(da.editor.buffer.text(), "1a\n");
    assert!(da.editor.buffer.is_dirty());
    assert_eq!(db.editor.buffer.text(), "2b\n", "my edits are kept");
    assert_eq!(
        db.disk,
        crate::disk::DiskWatch::Conflict,
        "and the disk change is asked about"
    );
    // Nothing on disk was overwritten.
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "a\n");
    assert_eq!(std::fs::read_to_string(&g).unwrap(), "theirs\n");
    let toast = b
        .messages
        .iter()
        .find(|m| m.starts_with("Restored 2 unsaved files"))
        .cloned();
    assert!(
        toast
            .as_deref()
            .is_some_and(|t| t.contains("1 changed on disk")),
        "{toast:?}"
    );
    // :discard drops them.
    b.switch_to(fa);
    b.run_command("discard");
    assert_eq!(b.doc.editor.buffer.text(), "a\n");
    assert!(!b.doc.editor.buffer.is_dirty());
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn unsaved_edits_survive_a_crash() {
    let d = disk_dir("backup");
    let f = d.join("a.txt");
    std::fs::write(&f, "saved\n").unwrap();
    let mut a = app("");
    a.state_dir = Some(d.join("state"));
    a.open_path(&f);
    type_str(&mut a, "unsaved ");
    assert!(a.backup_due());
    a.write_backups();
    assert!(!a.backup_due(), "written once per revision");
    drop(a); // crash: no discard_backups

    let mut b = app("");
    b.state_dir = Some(d.join("state"));
    b.settings.restore_unsaved = false; // ask instead
    b.open_path(&f);
    assert!(
        matches!(&b.overlay, Overlay::Prompt(p) if matches!(p.kind, crate::prompt::PromptKind::Choice(crate::prompt::Choice::Recover { .. })))
    );
    press(&mut b, KeyCode::Char('r'), KeyModifiers::NONE);
    assert_eq!(b.doc.editor.buffer.text(), "unsaved saved\n");
    assert!(b.doc.editor.buffer.is_dirty());
    press(&mut b, KeyCode::Char('s'), KeyModifiers::CONTROL);
    b.write_backups(); // clean now: the backup goes away
    let left = std::fs::read_dir(d.join("state/backup"))
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
        .count();
    assert_eq!(left, 0);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn large_files_open_without_syntax_or_lsp() {
    let d = disk_dir("large");
    let f = d.join("big.rs");
    std::fs::write(&f, "fn a() {}\n".repeat(crate::disk::LARGE_CHARS / 10 + 1)).unwrap();
    let mut a = app("");
    a.open_path(&f);
    assert_eq!(a.doc.size, crate::disk::SizeClass::Large);
    assert!(a.doc.syntax.is_none() && !a.doc.is_lsp_file());
    assert!(
        a.doc
            .editor
            .message
            .as_deref()
            .unwrap()
            .starts_with("Large file")
    );
    a.doc.editor.message = None;
    assert!(screen(&mut a, 100, 5)[4].contains("LARGE"));
    std::fs::remove_dir_all(&d).unwrap();
}

#[cfg(unix)]
#[test]
fn saving_a_read_only_file_offers_sudo() {
    use std::os::unix::fs::PermissionsExt;
    let d = disk_dir("sudo");
    let f = d.join("a.txt");
    std::fs::write(&f, "x\n").unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o444)).unwrap();
    let mut a = app("");
    a.open_path(&f);
    assert!(a.doc.editor.message.as_deref().unwrap().contains("sudo"));
    type_str(&mut a, "y");
    press(&mut a, KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(
        matches!(&a.overlay, Overlay::Prompt(p) if p.kind == crate::prompt::PromptKind::Choice(crate::prompt::Choice::SudoSave))
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn big_files_parse_on_a_worker_and_keep_old_colours_meanwhile() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let woke = Arc::new(AtomicUsize::new(0));
    let w = woke.clone();
    let wake: skink_term::WakeFn = Arc::new(move || {
        w.fetch_add(1, Ordering::SeqCst);
    });
    let mut syn = doc::Syntax::for_test(skink_syntax::Lang::Rust);
    let big = "fn a() {}\n".repeat(10_000);
    let mut buf = skink_core::Buffer::from_text("");
    buf.insert(0, &big);
    let r1 = buf.revision();
    syn.refresh(&buf, Some(&wake), (0, 20));
    assert!(matches!(syn.job, doc::ParseJob::Running { rev, .. } if rev == r1));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while woke.load(Ordering::SeqCst) == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "parse worker never woke"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    syn.refresh(&buf, Some(&wake), (0, 20));
    assert_eq!(syn.current(r1, (0, 20)).map(str::len), Some(big.len()));
    // An edit: the old tree stays shown while the (incremental) parse runs.
    buf.insert(buf.len_chars(), "fn b() {}\n");
    syn.refresh(&buf, Some(&wake), (0, 20));
    assert!(matches!(syn.shown, doc::Shown::Tree { rev, .. } if rev == r1));
    assert!(matches!(syn.job, doc::ParseJob::Running { rev, .. } if rev == r1 + 1));
}

#[test]
fn huge_files_parse_a_window_around_the_view() {
    // 30k lines (~390 KB): only ~3000 lines around the view get a tree.
    let mut syn = doc::Syntax::for_test(skink_syntax::Lang::Rust);
    let big: String = (0..30_000)
        .map(|i| format!("fn f{i}() {{ 1 }}\n"))
        .collect();
    let buf = skink_core::Buffer::from_text(&big);
    let rev = buf.revision();
    syn.refresh(&buf, None, (20_000, 20_040));
    assert!(matches!(
        syn.shown,
        doc::Shown::Tree {
            cover: doc::Cover::Lines {
                first: 18_500,
                last: 21_540
            },
            ..
        }
    ));
    let text = buf.text();
    let hl = syn.hl.highlights(&text, 20_000, 20_001);
    assert!(!hl[0].is_empty(), "coloured inside the window");
    assert!(
        syn.current(rev, (0, 40)).is_none(),
        "the top is not covered"
    );
    // Scrolling to the top moves the window there.
    syn.refresh(&buf, None, (0, 40));
    assert!(syn.current(rev, (0, 40)).is_some());
    assert!(!syn.hl.highlights(&text, 0, 1)[0].is_empty());
}

#[test]
fn incremental_parse_matches_a_fresh_parse() {
    let mut syn = doc::Syntax::for_test(skink_syntax::Lang::Rust);
    let mut buf = skink_core::Buffer::from_text("fn a() {\n    let x = 1;\n}\n");
    syn.refresh(&buf, None, (0, 3));
    buf.insert(13, "\"str // ");
    buf.remove(0, 3);
    buf.insert(0, "pub fn ");
    syn.refresh(&buf, None, (0, 3)); // incremental from the journal
    let text = buf.text();
    let inc = syn.hl.highlights(&text, 0, 3);
    let mut fresh = skink_syntax::Highlighter::new(skink_syntax::Lang::Rust);
    fresh.update(&text);
    assert_eq!(inc, fresh.highlights(&text, 0, 3));
}

#[test]
fn renaming_in_the_tree_moves_open_tabs_and_folders_are_remembered() {
    let d = disk_dir("treeops");
    std::fs::create_dir_all(d.join("src/deep")).unwrap();
    std::fs::write(d.join("src/a.rs"), "fn a() {}\n").unwrap();
    let state = d.join("state");
    let mut a = app("");
    a.state_dir = Some(state.clone());
    a.open_path(&d.join("src/a.rs"));
    a.set_tree_root(d.clone(), true);
    // The open file is revealed and selected; rename it into a new folder.
    assert_eq!(a.tree().unwrap().selected_node().unwrap().name, "a.rs");
    press(&mut a, KeyCode::Char('r'), KeyModifiers::NONE);
    for _ in 0.."src/a.rs".len() {
        press(&mut a, KeyCode::Backspace, KeyModifiers::NONE);
    }
    type_str(&mut a, "lib/b.rs");
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let moved = doc::canonical(&d.join("lib/b.rs"));
    assert!(moved.is_file());
    assert_eq!(a.doc.canon.as_ref(), Some(&moved), "the open tab follows");
    type_str(&mut a, "x"); // tree still focused: plain keys stay in the tree
    press(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    a.doc.editor.insert_text("// moved\n");
    press(&mut a, KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(
        std::fs::read_to_string(&moved)
            .unwrap()
            .starts_with("// moved")
    );

    a.shutdown();
    let mut b = app("");
    b.state_dir = Some(state);
    b.set_tree_root(d.clone(), true);
    let names: Vec<_> = b
        .tree()
        .unwrap()
        .nodes
        .iter()
        .map(|n| n.name.clone())
        .collect();
    assert!(
        names.contains(&"b.rs".to_string()),
        "lib/ re-opened: {names:?}"
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn expand_and_shrink_selection_by_syntax() {
    let d = disk_dir("expand");
    let f = d.join("a.rs");
    std::fs::write(&f, "fn main() { foo(1, 22); }\n").unwrap();
    let mut a = app("");
    a.open_path(&f);
    a.doc.editor.goto(Some(1), Some(21)); // inside 22
    let sel = |a: &App| a.doc.editor.selected_text().unwrap_or_default();
    press(&mut a, KeyCode::Char('o'), KeyModifiers::ALT);
    assert_eq!(sel(&a), "22");
    press(&mut a, KeyCode::Char('o'), KeyModifiers::ALT);
    assert_eq!(sel(&a), "(1, 22)");
    press(&mut a, KeyCode::Char('o'), KeyModifiers::ALT);
    assert_eq!(sel(&a), "foo(1, 22)");
    press(&mut a, KeyCode::Char('i'), KeyModifiers::ALT);
    assert_eq!(sel(&a), "(1, 22)");
    press(&mut a, KeyCode::Char('i'), KeyModifiers::ALT);
    press(&mut a, KeyCode::Char('i'), KeyModifiers::ALT);
    assert_eq!(sel(&a), "", "back to the cursor");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn find_bar_replaces_inside_the_selection() {
    let mut a = app("x1\nx2\nx3\n");
    a.doc.editor.goto(Some(2), Some(1));
    press(&mut a, KeyCode::Down, KeyModifiers::SHIFT);
    press(&mut a, KeyCode::End, KeyModifiers::SHIFT); // lines 2-3 selected
    press(&mut a, KeyCode::Char('f'), KeyModifiers::CONTROL);
    for _ in 0..10 {
        press(&mut a, KeyCode::Backspace, KeyModifiers::NONE);
    }
    type_str(&mut a, "x");
    assert_eq!(
        a.doc.editor.message.as_deref(),
        Some("1 of 2"),
        "counts in the selection"
    );
    press(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    type_str(&mut a, "y");
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.doc.editor.buffer.text(), "x1\ny2\ny3\n");
    assert_eq!(a.doc.editor.message.as_deref(), Some("replaced 2 matches"));
    // Alt-S switches to the whole file.
    press(&mut a, KeyCode::Char('z'), KeyModifiers::CONTROL);
    a.doc.editor.goto(Some(2), Some(1));
    press(&mut a, KeyCode::Down, KeyModifiers::SHIFT);
    press(&mut a, KeyCode::Char('f'), KeyModifiers::CONTROL);
    press(&mut a, KeyCode::Char('s'), KeyModifiers::ALT);
    assert!(a.doc.editor.message.as_deref().unwrap().ends_with("of 3"));
}

#[test]
fn a_long_path_never_pushes_the_position_off_the_status_line() {
    let mut a = app("x");
    let deep = format!("/{}/main.go", "very-long-folder-name/".repeat(8));
    a.doc.editor.buffer.set_path(deep.into());
    type_str(&mut a, "y");
    let s = screen(&mut a, 60, 4);
    assert!(s[3].ends_with("1:2"), "{s:#?}");
    assert!(s[3].contains("\u{2026}"), "cut with an ellipsis: {s:#?}");
    assert!(s[3].contains("main.go [+]"), "{s:#?}");
}

#[test]
fn long_lines_show_a_horizontal_thumb() {
    use ratatui::style::Modifier;
    // The thumb underlines the bottom text row; its text stays readable.
    let underlined = |a: &mut App| {
        let mut t = Terminal::new(TestBackend::new(60, 6)).unwrap();
        t.draw(|f| a.render(f)).unwrap();
        let buf = t.backend().buffer();
        (0..60).any(|x| buf[(x, 4)].modifier.contains(Modifier::UNDERLINED))
    };
    let mut a = app(&format!("{}\n2\n3\nlast row text\n", "x".repeat(200)));
    assert!(underlined(&mut a));
    let s = screen(&mut a, 60, 6);
    assert!(s[4].contains("last row text"), "{s:#?}");
    let mut b = app("short\nlines\n\n\n");
    assert!(!underlined(&mut b));
}

#[test]
fn the_tree_scrolls_sideways_for_long_names() {
    let d = disk_dir("treeh");
    std::fs::write(d.join(format!("{}END.txt", "long_".repeat(12))), "").unwrap();
    let mut a = app("");
    a.set_tree_root(d.clone(), true);
    let row = |a: &mut App| screen(a, 80, 6)[3].clone();
    assert!(!row(&mut a).contains("END"));
    let tree = a.areas.tree;
    for _ in 0..10 {
        a.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollRight,
            column: tree.x + 2,
            row: tree.y + 3,
            modifiers: KeyModifiers::NONE,
        });
    }
    assert!(row(&mut a).contains("END"), "{}", row(&mut a));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn zoom_pane_shows_only_the_text() {
    let mut a = app("one\ntwo");
    let normal = screen(&mut a, 40, 4);
    assert!(normal[3].contains("EDIT"));
    press(&mut a, KeyCode::Char('z'), KeyModifiers::ALT);
    let z = screen(&mut a, 40, 4);
    assert!(
        z[0].contains("one") && !z.iter().any(|l| l.contains("EDIT")),
        "{z:#?}"
    );
    press(&mut a, KeyCode::Char('f'), KeyModifiers::CONTROL);
    assert!(
        screen(&mut a, 40, 4)[3].contains("Find"),
        "prompts still show"
    );
}

#[test]
fn clicking_the_tree_focuses_it_so_dot_toggles_dotfiles() {
    // Owner report: nothing showed which pane had the keys, and `.` meant
    // for the tree went into the document.
    let d = disk_dir("focus");
    std::fs::write(d.join(".env"), "x").unwrap();
    std::fs::write(d.join("a.rs"), "fn a() {}\n").unwrap();
    let mut a = app("doc");
    a.set_tree_root(d.clone(), true);
    a.focus_main();
    let before = screen(&mut a, 80, 10);
    assert!(before[1].contains(" Files") && !before[1].contains("(focused)"));
    // Click the empty space under the entries: the tree takes the keys.
    a.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 2,
        row: 8,
        modifiers: KeyModifiers::NONE,
    });
    assert!(a.focus() == Focus::Tree);
    let after = screen(&mut a, 80, 10);
    assert!(after[1].contains("Files  (focused)"), "{after:?}");
    assert!(after[9].contains("TREE"));
    assert!(!after.iter().any(|l| l.contains(".env")));
    press(&mut a, KeyCode::Char('.'), KeyModifiers::NONE);
    assert_eq!(a.doc.editor.buffer.text(), "doc", "no dot in the document");
    assert!(screen(&mut a, 80, 10).iter().any(|l| l.contains(".env")));
    // Clicking a tab hands the keys back to the editor.
    a.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 30,
        row: 0,
        modifiers: KeyModifiers::NONE,
    });
    assert!(a.focus() == Focus::Main);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn alt_h_toggles_dotfiles_from_the_editor_even_with_the_tree_hidden() {
    let d = disk_dir("altdot");
    std::fs::write(d.join(".hidden"), "x").unwrap();
    let mut a = app("doc");
    a.set_tree_root(d.clone(), false);
    press(&mut a, KeyCode::Char('h'), KeyModifiers::ALT);
    assert_eq!(a.doc.editor.buffer.text(), "doc");
    assert_eq!(a.doc.editor.message.as_deref(), Some("Hidden files shown"));
    assert!(a.tree().unwrap().show_hidden);
    a.run_command("tree hidden");
    assert_eq!(a.doc.editor.message.as_deref(), Some("Hidden files hidden"));
    std::fs::remove_dir_all(&d).unwrap();
}

// ---- code intelligence (v0.3) against an in-process fake server ----------

mod intel_fake {
    use skink_core::Backend;
    use skink_lsp::*;
    use std::path::{Path, PathBuf};

    /// Canned answers; `other` is a second file for jumps.
    pub struct Fake {
        pub other: PathBuf,
    }

    fn loc(path: &Path, line: usize, col: usize) -> Location {
        Location {
            path: path.to_path_buf(),
            range: Range::new(Position::new(line, col), Position::new(line, col + 3)),
        }
    }

    impl LspProvider for Fake {
        fn backend(&self) -> Backend {
            Backend::Local
        }
        fn did_open(&self, _: &Path, _: &str) -> Result<()> {
            Ok(())
        }
        fn did_change(&self, _: &Path, _: &str) -> Result<()> {
            Ok(())
        }
        fn did_save(&self, _: &Path) -> Result<()> {
            Ok(())
        }
        fn did_close(&self, _: &Path) -> Result<()> {
            Ok(())
        }
        fn hover(&self, _: &Path, _: Position) -> Result<Option<Hover>> {
            Ok(Some(Hover {
                text: "```rust\nfn push(&mut self, value: T)\n```\nAppends".into(),
                range: None,
            }))
        }
        fn definition(&self, _: &Path, _: Position) -> Result<Vec<Location>> {
            Ok(vec![loc(&self.other, 2, 4)])
        }
        fn references(&self, p: &Path, _: Position, _: bool) -> Result<Vec<Location>> {
            Ok(vec![loc(p, 0, 0), loc(&self.other, 2, 4)])
        }
        fn completion(&self, _: &Path, _: Position) -> Result<Vec<CompletionItem>> {
            let item = |label: &str, text: &str, snippet| CompletionItem {
                label: label.into(),
                insert_text: text.into(),
                snippet,
                documentation: Some("Appends an element".into()),
                kind: ItemKind::Method,
                detail: Some("fn".into()),
                sort_text: None,
                edit: None,
                additional_edits: vec![],
                resolve: Default::default(),
            };
            let mut len = item("len", "len()", false);
            len.documentation = None;
            len.resolve = skink_lsp::Resolve::Available(serde_json::json!({"label": "len"}));
            Ok(vec![
                item("pop", "pop()", false),
                item("push", "push(${1:value}, ${2:n})$0", true),
                len,
            ])
        }
        fn resolve_completion(&self, _: &Path, item: &CompletionItem) -> Result<Option<String>> {
            Ok(Some(format!("Returns the length ({})", item.label)))
        }
        fn will_rename_files(
            &self,
            renames: &[(std::path::PathBuf, std::path::PathBuf)],
        ) -> Result<Option<WorkspaceEdit>> {
            // A note at the top of the moved file (still under its old name).
            let (from, to) = &renames[0];
            let name = to.file_stem().unwrap().to_string_lossy();
            Ok(Some(WorkspaceEdit {
                files: vec![FileEdit {
                    path: from.clone(),
                    edits: vec![TextEdit {
                        range: Range::new(Position::new(0, 0), Position::new(0, 0)),
                        new_text: format!("// now {name}\n"),
                    }],
                }],
                ops: vec![],
            }))
        }
        fn rename(&self, p: &Path, _: Position, name: &str) -> Result<Option<WorkspaceEdit>> {
            // `target` in main.rs (line 2) and in other.rs (line 3).
            let edit = |path: &Path, line, col| FileEdit {
                path: path.to_path_buf(),
                edits: vec![TextEdit {
                    range: Range::new(Position::new(line, col), Position::new(line, col + 6)),
                    new_text: name.to_owned(),
                }],
            };
            Ok(Some(WorkspaceEdit {
                files: vec![edit(p, 1, 4), edit(&self.other, 2, 3)],
                ops: vec![],
            }))
        }
        fn formatting(&self, _: &Path, _: FormattingOptions) -> Result<Vec<TextEdit>> {
            // "let  x=1;" -> "let x = 1;"
            Ok(vec![
                TextEdit {
                    range: Range::new(Position::new(0, 4), Position::new(0, 5)),
                    new_text: String::new(),
                },
                TextEdit {
                    range: Range::new(Position::new(0, 6), Position::new(0, 7)),
                    new_text: " = ".into(),
                },
            ])
        }
        fn signature_help(&self, _: &Path, _: Position) -> Result<Option<SignatureHelp>> {
            Ok(None)
        }
        fn document_symbols(&self, _: &Path) -> Result<Vec<DocumentSymbol>> {
            let r = Range::new(Position::new(1, 3), Position::new(1, 6));
            Ok(vec![DocumentSymbol {
                name: "main".into(),
                detail: None,
                kind: ItemKind::Function,
                range: r,
                selection_range: r,
                children: vec![],
            }])
        }
        fn code_actions(&self, p: &Path, _: Range, _: &[Diagnostic]) -> Result<Vec<CodeAction>> {
            Ok(vec![CodeAction {
                title: "Add semicolon".into(),
                kind: Some("quickfix".into()),
                preferred: true,
                edit: Some(WorkspaceEdit {
                    files: vec![FileEdit {
                        path: p.to_path_buf(),
                        edits: vec![TextEdit {
                            range: Range::new(Position::new(1, 0), Position::new(1, 0)),
                            new_text: "// fixed\n".into(),
                        }],
                    }],
                    ops: vec![],
                }),
                command: None,
            }])
        }
        fn diagnostics(&self, _: &Path) -> Vec<Diagnostic> {
            Vec::new()
        }
        fn document_highlights(&self, _: &Path, pos: Position) -> Result<Vec<Highlight>> {
            // Two chars there, and two written on the next line.
            let at = |line, access| Highlight {
                range: Range::new(Position::new(line, 0), Position::new(line, 2)),
                access,
            };
            Ok(vec![
                at(pos.line, Access::Read),
                at(pos.line + 1, Access::Write),
            ])
        }
        fn inline_completions(&self, _: &Path, pos: Position) -> Result<Vec<InlineCompletion>> {
            let at = Position::new(pos.line, pos.col);
            Ok(vec![InlineCompletion {
                text: "two three\nfour".into(),
                range: Some(Range::new(at, at)),
            }])
        }
        fn semantic_tokens(&self, _: &Path) -> Result<Vec<SemanticToken>> {
            Ok(vec![SemanticToken {
                line: 1,
                start: 0,
                end: 2,
                kind: TokenKind::Macro,
                modifiers: vec![TokenModifier::Deprecated],
            }])
        }
        fn folding_ranges(&self, _: &Path) -> Result<Vec<FoldingRange>> {
            // A region that indentation cannot see.
            Ok(vec![FoldingRange {
                start_line: 0,
                end_line: 3,
            }])
        }
    }
}

/// An app with `main.rs` (and `other.rs`) open against the fake server.
fn intel_app(tag: &str, text: &str) -> (App, PathBuf) {
    let d = disk_dir(tag);
    std::fs::write(d.join("main.rs"), text).unwrap();
    std::fs::write(d.join("other.rs"), "\n\nfn target() {}\n").unwrap();
    let mut a = app("");
    a.lsp_enabled = true;
    a.set_wake(std::sync::Arc::new(|| {}));
    a.lsp = Some(crate::lsp::LspLink::with_provider(
        std::sync::Arc::new(intel_fake::Fake {
            other: doc::canonical(&d.join("other.rs")),
        }),
        || {},
    ));
    a.open_path(&d.join("main.rs"));
    assert!(a.doc.lsp.is_open());
    (a, d)
}

/// Run the event loop's background step until no question is pending.
fn settle(a: &mut App) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !a.intel.waiting.is_empty() && std::time::Instant::now() < deadline {
        a.poll_background();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    a.poll_background();
}

#[test]
fn completion_filters_while_typing_and_snippet_tabstops_follow_tab() {
    let (mut a, d) = intel_app("complete", "fn main() {\n    v.\n}\n");
    a.doc.editor.goto(Some(2), Some(7)); // after "v."
    type_str(&mut a, "pu"); // two word chars: asks the server
    settle(&mut a);
    let s = screen(&mut a, 80, 12);
    assert!(s.iter().any(|l| l.contains("push")), "{s:?}");
    assert!(!s.iter().any(|l| l.contains(" pop")), "filtered by 'pu'");
    assert!(
        s.iter().any(|l| l.contains("Appends an element")),
        "docs panel"
    );
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.doc.editor.buffer.line_text(1), "    v.push(value, n)");
    assert_eq!(a.doc.editor.selected_text().as_deref(), Some("value"));
    type_str(&mut a, "item"); // replaces the selected placeholder
    press(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(a.doc.editor.selected_text().as_deref(), Some("n"));
    press(&mut a, KeyCode::Tab, KeyModifiers::NONE); // $0: after the call
    assert_eq!(a.doc.editor.buffer.line_text(1), "    v.push(item, n)");
    assert_eq!(a.doc.editor.cursor.col, 19);
    press(&mut a, KeyCode::Tab, KeyModifiers::NONE); // session over: a real tab
    assert!(
        a.doc.editor.buffer.line_text(1).ends_with('\t')
            || a.doc.editor.buffer.line_text(1).ends_with("  ")
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn definition_references_and_results_tab_jumps() {
    let (mut a, d) = intel_app("goto", "fn main() {\n    target();\n}\n");
    press(&mut a, KeyCode::Char('g'), KeyModifiers::ALT);
    settle(&mut a);
    assert!(a.doc.canon.as_ref().unwrap().ends_with("other.rs"));
    assert_eq!((a.doc.editor.cursor.line, a.doc.editor.cursor.col), (2, 4));
    a.open_path(&d.join("main.rs"));
    press(&mut a, KeyCode::Char('r'), KeyModifiers::ALT);
    settle(&mut a);
    assert!(a.doc.title().starts_with("References"), "{}", a.doc.title());
    assert!(a.doc.editor.buffer.text().contains("other.rs:3:5"));
    press(&mut a, KeyCode::Down, KeyModifiers::NONE);
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.doc.canon.as_ref().unwrap().ends_with("other.rs"));
    assert_eq!(a.doc.editor.cursor.line, 2);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn format_on_save_formats_then_saves_and_code_action_applies() {
    let (mut a, d) = intel_app("format", "let  x=1;\nfoo\n");
    a.settings.format_on_save = true;
    type_str(&mut a, "");
    a.doc.editor.goto(Some(2), Some(4));
    type_str(&mut a, "d");
    press(&mut a, KeyCode::Char('s'), KeyModifiers::CONTROL);
    settle(&mut a);
    let disk = std::fs::read_to_string(d.join("main.rs")).unwrap();
    assert_eq!(disk, "let x = 1;\nfood\n");
    assert!(!a.doc.editor.buffer.is_dirty());
    // Alt-Enter: code actions in a list; Enter applies the edit.
    press(&mut a, KeyCode::Enter, KeyModifiers::ALT);
    settle(&mut a);
    assert!(
        matches!(&a.overlay, Overlay::Picker(p) if p.mode == crate::picker::Mode::Choices("Code actions".into()))
    );
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.doc.editor.buffer.line_text(1), "// fixed");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn quick_open_modes_outline_and_command_palette() {
    let (mut a, d) = intel_app("modes", "\nfn main() {}\n");
    press(&mut a, KeyCode::Char('r'), KeyModifiers::CONTROL); // outline
    settle(&mut a);
    let s = screen(&mut a, 80, 12);
    assert!(
        s.iter().any(|l| l.contains("Symbols in file")) && s.iter().any(|l| l.contains("main"))
    );
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!((a.doc.editor.cursor.line, a.doc.editor.cursor.col), (1, 3));
    // `>` switches quick open to commands; Enter runs one.
    a.open_picker();
    type_str(&mut a, ">problems");
    let s = screen(&mut a, 80, 12);
    assert!(s.iter().any(|l| l.contains("Commands")), "{s:?}");
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.doc.title().starts_with("Problems"), "{}", a.doc.title());
    // F1: one ">" in the prompt; descriptions match ("every file" finds
    // project search, whose name says FindInFiles).
    press(&mut a, KeyCode::F(1), KeyModifiers::NONE);
    type_str(&mut a, "every file");
    let s = screen(&mut a, 100, 14);
    assert!(!s.iter().any(|l| l.contains("> >")), "{s:?}");
    let Overlay::Picker(p) = &a.overlay else {
        panic!("palette")
    };
    assert!(
        p.matches()
            .iter()
            .any(|i| i.detail.to_lowercase().contains("every file")),
        "{s:?}"
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn markdown_preview_renders_live_and_toggles_back() {
    let dir = std::env::temp_dir().join(format!("skink-ui-md-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let md = dir.join("notes.md");
    std::fs::write(&md, "# Plan\n\n- [ ] ship\n").unwrap();
    let mut a = app("");
    a.open_path(&md);
    press(&mut a, KeyCode::Char('v'), KeyModifiers::ALT);
    let s = screen(&mut a, 60, 12);
    assert!(
        s.iter().any(|l| l.contains("Plan")) && s.iter().any(|l| l.contains("☐ ship")),
        "{s:?}"
    );
    assert!(
        !s.iter().any(|l| l.contains("# Plan")),
        "markup is rendered, not shown: {s:?}"
    );
    // Back to the source, edit, and the preview follows.
    press(&mut a, KeyCode::Char('v'), KeyModifiers::ALT);
    assert!(a.doc.editor.buffer.text().starts_with("# Plan"));
    a.doc.editor.insert_text("Intro *now*\n\n");
    press(&mut a, KeyCode::Char('v'), KeyModifiers::ALT);
    let s = screen(&mut a, 60, 12);
    assert!(s.iter().any(|l| l.contains("Intro now")), "{s:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn previews_follow_the_file_on_disk_without_input() {
    for (name, source_open, split) in [
        ("source tab open", true, false),
        ("source tab closed", false, false),
        ("in an unfocused split", true, true),
        ("in an unfocused split, source tab closed", false, true),
    ] {
        let dir = disk_dir("preview");
        let md = dir.join("notes.md");
        std::fs::write(&md, "# Old\n").unwrap();
        let mut a = app("");
        a.open_path(&md);
        let source = a.active;
        a.toggle_preview();
        if !source_open {
            a.close_tab(source);
        }
        if split {
            a.split(crate::panes::Axis::Columns);
            a.new_scratch_tab();
        }
        screen(&mut a, 100, 12);
        touch_later(&md, "# Brand new\n");
        assert!(
            a.next_timeout().is_some(),
            "{name}: the loop wakes by itself"
        );
        std::thread::sleep(a.next_timeout().unwrap());
        a.on_timeout();
        let s = screen(&mut a, 100, 12);
        assert!(s.iter().any(|l| l.contains("Brand new")), "{name}: {s:#?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// Draw until no picture is loading (10 s at most).
fn pictures_drawn(a: &mut App, w: u16, h: u16) -> ratatui::buffer::Buffer {
    // The colours must not depend on the terminal running the tests.
    a.theme = crate::theme::Theme::tokyo_night(true);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    loop {
        let buf = t.draw(|f| a.render(f)).unwrap().buffer.clone();
        if !a.pictures.store.loading() {
            return buf;
        }
        assert!(std::time::Instant::now() < deadline, "picture did not load");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn red_blocks(buf: &ratatui::buffer::Buffer) -> usize {
    buf.content()
        .iter()
        .filter(|c| c.symbol() == "▀" && c.fg == ratatui::style::Color::Rgb(255, 0, 0))
        .count()
}

/// A red PNG.
fn red_png(path: &std::path::Path, w: u32, h: u32) {
    let file = std::fs::File::create(path).unwrap();
    let mut e = png::Encoder::new(file, w, h);
    e.set_color(png::ColorType::Rgb);
    let data = [255, 0, 0].repeat((w * h) as usize);
    e.write_header().unwrap().write_image_data(&data).unwrap();
}

#[cfg(feature = "svg-preview")]
#[test]
fn svg_preview_draws_half_blocks() {
    let dir = disk_dir("svg");
    let svg = dir.join("dot.svg");
    std::fs::write(
        &svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="#ff0000"/></svg>"##,
    )
    .unwrap();
    let mut a = app("");
    a.open_path(&svg);
    a.toggle_preview();
    let red = red_blocks(&pictures_drawn(&mut a, 40, 12));
    assert!(red > 10, "{red} red cells");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_image_file_opens_as_a_picture_and_follows_the_disk() {
    let dir = disk_dir("imgfile");
    let png = dir.join("dot.png");
    red_png(&png, 10, 10);
    let mut a = app("");
    a.open_path(&png);
    let red = red_blocks(&pictures_drawn(&mut a, 40, 12));
    assert!(red > 10, "{red} red cells");
    // Opening it again selects the same tab.
    let tabs = a.tabs.len();
    a.open_path(&png);
    assert_eq!(a.tabs.len(), tabs);
    // A file that stops being a picture says so instead.
    std::fs::write(&png, "not a picture at all").unwrap();
    let buf = pictures_drawn(&mut a, 60, 12);
    assert_eq!(red_blocks(&buf), 0);
    let text: String = buf.content().iter().map(|c| c.symbol()).collect();
    assert!(text.contains("not a PNG"), "{text}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn markdown_shows_local_pictures_and_the_alt_text_of_others() {
    let dir = disk_dir("mdimg");
    red_png(&dir.join("a.png"), 40, 40);
    let md = dir.join("a.md");
    std::fs::write(
        &md,
        "before\n\n![local](a.png)\n\n![remote](https://a.b/c.png)\n\nafter\n",
    )
    .unwrap();
    let mut a = app("");
    a.open_path(&md);
    a.toggle_preview();
    let buf = pictures_drawn(&mut a, 60, 20);
    // 40 px is 4 cells by 2.
    assert_eq!(red_blocks(&buf), 8);
    let text: String = buf.content().iter().map(|c| c.symbol()).collect();
    assert!(text.contains("remote") && !text.contains("local"), "{text}");
    // Scrolled half out of view: one row of it is left.
    let line = a.rendered_preview().unwrap().pictures[0].line;
    a.doc.editor.goto(Some(line + 2), Some(1));
    a.doc.editor.scroll = line + 1;
    assert_eq!(red_blocks(&pictures_drawn(&mut a, 60, 8)), 4);
    // Off: alt text, no picture.
    let mut off = a.settings.clone();
    off.images = "off".into();
    a.apply_settings(off);
    a.doc.editor.goto(Some(1), Some(1));
    a.doc.editor.scroll = 0;
    let buf = pictures_drawn(&mut a, 60, 20);
    let text: String = buf.content().iter().map(|c| c.symbol()).collect();
    assert!(red_blocks(&buf) == 0 && text.contains("local"), "{text}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn real_graphics_and_large_headings_leave_their_cells_to_the_terminal() {
    let dir = disk_dir("places");
    red_png(&dir.join("a.png"), 40, 40);
    let md = dir.join("a.md");
    std::fs::write(&md, "# Big\n\ntext\n\n![p](a.png)\n\n## Less big\n").unwrap();
    let mut a = app("");
    a.caps.big = true;
    a.settings.images = "kitty".into();
    a.open_path(&md);
    a.toggle_preview();
    let buf = pictures_drawn(&mut a, 60, 24);
    let sizes: Vec<(u16, u16)> = a
        .extras
        .places
        .iter()
        .map(|p| (p.rect.width, p.rect.height))
        .collect();
    // "Big" doubled, "Less big" at one and a half, the picture's cells.
    assert_eq!(sizes, [(6, 2), (12, 2), (4, 2)]);
    for p in &a.extras.places {
        assert!(p.rect.positions().all(|at| buf[at].skip));
    }
    // A menu drawn over one takes it away while it is open.
    a.open_menu();
    let buf = pictures_drawn(&mut a, 60, 24);
    assert!(a.extras.places.len() < 3, "{:?}", a.extras.places);
    assert!(!buf[(2, 2)].skip);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn lightbulb_marks_a_line_with_code_actions() {
    let (mut a, d) = intel_app("bulb", "fn main() {\n    x\n}\n");
    a.doc.editor.goto(Some(2), Some(5));
    settle(&mut a); // first pass asks, the next one reads the answer
    settle(&mut a);
    let s = screen(&mut a, 60, 6);
    // Row 0 is the tab bar; rows 1.. are lines 1..
    assert!(s[2].starts_with('*'), "bulb in the sign column: {s:?}");
    assert!(!s[1].starts_with('*'), "only on the cursor line: {s:?}");
    // Moving away hides it until that line's answer arrives.
    a.doc.editor.goto(Some(1), Some(1));
    let s = screen(&mut a, 60, 6);
    assert!(!s[2].starts_with('*'), "{s:?}");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn completion_docs_left_out_are_resolved_for_the_selected_item() {
    let (mut a, d) = intel_app("resolve", "fn main() {\n    v.\n}\n");
    a.doc.editor.goto(Some(2), Some(7));
    type_str(&mut a, "le");
    settle(&mut a); // completion answer
    settle(&mut a); // resolve question and answer
    let s = screen(&mut a, 80, 12);
    assert!(s.iter().any(|l| l.contains("len")), "{s:?}");
    assert!(
        s.iter().any(|l| l.contains("Returns the length (len)")),
        "docs fetched lazily: {s:?}"
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn rename_symbol_goes_through_the_preview_and_applies_checked_files() {
    let (mut a, d) = intel_app("rename", "fn main() {\n    target();\n}\n");
    a.doc.editor.goto(Some(2), Some(6));
    a.rename_symbol("goal");
    settle(&mut a);
    assert!(a.refactor_open(), "rename opens the preview");
    // Uncheck the second file (rows: file, hunk, file, hunk).
    for _ in 0..2 {
        press(&mut a, KeyCode::Down, KeyModifiers::NONE);
    }
    press(&mut a, KeyCode::Char(' '), KeyModifiers::NONE);
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.refactor_open());
    a.open_path(&d.join("main.rs"));
    assert_eq!(a.doc.editor.buffer.line_text(1), "    goal();");
    a.open_path(&d.join("other.rs"));
    assert_eq!(
        a.doc.editor.buffer.line_text(2),
        "fn target() {}",
        "unchecked file untouched"
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn tree_move_asks_will_rename_and_shows_the_edits_in_the_preview() {
    let (mut a, d) = intel_app("willrename", "fn main() {}\n");
    a.set_tree_root(doc::canonical(&d), true);
    let from = doc::canonical(&d.join("other.rs"));
    a.finish_rename(&from, "sub/moved.rs");
    assert!(from.exists(), "the move waits for the servers");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !a.refactor_open() && std::time::Instant::now() < deadline {
        a.poll_background();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(a.refactor_open(), "server edits open the preview");
    let to = d.join("sub/moved.rs");
    assert!(to.exists() && !from.exists());
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    a.open_path(&to);
    // The edit was against the old path and landed on the moved file.
    assert_eq!(a.doc.editor.buffer.line_text(0), "// now moved");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn split_panes_share_the_buffer_but_keep_their_own_cursor() {
    let mut a = app("one\ntwo\nthree\n");
    a.doc.editor.goto(Some(3), Some(1));
    press(&mut a, KeyCode::Char('\\'), KeyModifiers::CONTROL); // VSplit
    assert!(a.panes.is_split());
    // The new pane starts where the old one was, then moves on its own.
    assert_eq!(a.doc.editor.cursor.line, 2);
    press(&mut a, KeyCode::Home, KeyModifiers::CONTROL);
    type_str(&mut a, "X");
    let s = screen(&mut a, 81, 8);
    // Both halves show the edit (row 0 tab bar, row 1 pane titles).
    assert_eq!(s[2].matches("Xone").count(), 2, "{s:?}");
    // Back to the first pane: its cursor is still on line 3.
    press(&mut a, KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert_eq!(a.doc.editor.cursor.line, 2);
    press(&mut a, KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert_eq!((a.doc.editor.cursor.line, a.doc.editor.cursor.col), (0, 1));
    // Alt-Q closes the focused pane; the file stays open.
    press(&mut a, KeyCode::Char('q'), KeyModifiers::ALT);
    assert!(!a.panes.is_split());
    assert_eq!(a.doc.editor.buffer.text(), "Xone\ntwo\nthree\n");
}

#[test]
fn closing_a_tab_shown_in_another_pane_repoints_that_pane() {
    let d = disk_dir("splitclose");
    std::fs::write(d.join("a.txt"), "aaa").unwrap();
    std::fs::write(d.join("b.txt"), "bbb").unwrap();
    let mut a = app("");
    a.open_path(&d.join("a.txt"));
    a.split(crate::panes::Axis::Columns);
    a.open_path(&d.join("b.txt"));
    a.next_split(1); // back to the pane with a.txt
    a.close_tab(a.active);
    let s = screen(&mut a, 81, 6);
    assert!(s[2].contains("bbb"), "{s:?}");
    assert!(a.panes.panes().iter().all(|p| p.tab < a.tabs.len()));
    std::fs::remove_dir_all(&d).unwrap();
}

/// Poll a project search until it is no longer running.
fn finish_search(a: &mut App) {
    let t = std::time::Instant::now();
    while matches!(a.search, crate::projsearch::SearchJob::Running { .. }) {
        assert!(t.elapsed().as_secs() < 10, "search did not finish");
        std::thread::sleep(std::time::Duration::from_millis(5));
        a.poll_search();
    }
}

#[test]
fn project_search_streams_results_grouped_by_file_and_replaces_via_preview() {
    let d = disk_dir("projsearch");
    std::fs::create_dir_all(d.join("src")).unwrap();
    std::fs::write(d.join("src/a.rs"), "fn alpha() {}\nlet x = alpha();\n").unwrap();
    std::fs::write(d.join("b.txt"), "no match here\nALPHA upper\n").unwrap();
    std::fs::write(d.join(".ignore"), "skip/\n").unwrap();
    std::fs::create_dir_all(d.join("skip")).unwrap();
    std::fs::write(d.join("skip/c.txt"), "alpha").unwrap();
    let mut a = app("");
    a.search_in(vec![d.clone()], "alpha");
    finish_search(&mut a);
    let text = a.doc.editor.buffer.text();
    // Smart case: lower-case query matches ALPHA; ignored dir skipped.
    assert!(text.starts_with("3 matches in 2 files"), "{text}");
    assert!(
        text.contains("src/a.rs (2)") || text.contains("src\\a.rs (2)"),
        "{text}"
    );
    assert!(!text.contains("c.txt"), "{text}");
    // Enter on a match jumps to it.
    let row = text.lines().position(|l| l.contains("let x")).unwrap();
    a.doc.editor.goto(Some(row + 1), Some(1));
    assert!(a.follow_link());
    assert_eq!(a.doc.editor.cursor.line, 1);
    assert_eq!(a.doc.editor.cursor.col, 8);
    // Replace goes through the refactor preview, one patch per file.
    a.project_replace("beta");
    let crate::refactor::PreviewState::Open(p) = &a.ai.preview else {
        panic!("no preview");
    };
    assert_eq!(p.files.len(), 2);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn structural_search_and_replace_in_files_of_the_current_language() {
    let d = disk_dir("sgrep");
    std::fs::create_dir_all(d.join("src")).unwrap();
    std::fs::write(d.join("Cargo.toml"), "").unwrap();
    std::fs::write(d.join("src/a.rs"), "fn a() { foo(1, 2); }\n").unwrap();
    std::fs::write(d.join("src/b.rs"), "fn b() {\n    foo(x,\n        y);\n}\n").unwrap();
    std::fs::write(d.join("c.py"), "foo(1, 2)\n").unwrap();
    let mut a = app("");
    a.open_path(&d.join("src/a.rs"));
    a.run_command("sgrep foo($A, $B)");
    finish_search(&mut a);
    let text = a.doc.editor.buffer.text();
    assert!(text.starts_with("2 matches in 2 files"), "{text}");
    assert!(!text.contains("c.py"), "{text}");
    a.run_command("srep foo($A, $B) => bar($B, $A)");
    let crate::refactor::PreviewState::Open(p) = &a.ai.preview else {
        panic!("no preview: {:?}", a.doc.editor.message);
    };
    assert_eq!(p.files.len(), 2);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn safe_delete_blocks_on_outside_uses_and_previews_otherwise() {
    use crate::refactors::{Check, Deletion};
    let d = disk_dir("safedel");
    let src = "fn keep() { gone(); }\n\nfn gone() {\n    gone();\n}\n";
    std::fs::write(d.join("a.rs"), src).unwrap();
    let mut a = app("");
    a.open_path(&d.join("a.rs"));
    a.doc.editor.goto(Some(3), Some(5));
    // No server: say how to force it.
    a.safe_delete(Check::Refs);
    assert!(
        a.doc
            .editor
            .message
            .as_deref()
            .unwrap()
            .contains(":safedelete!")
    );
    let path = a.doc.canon.clone().unwrap();
    let loc = |line, col| skink_lsp::Location {
        path: path.clone(),
        range: skink_lsp::Range {
            start: skink_lsp::Position { line, col },
            end: skink_lsp::Position { line, col: col + 4 },
        },
    };
    let del = || Deletion {
        path: path.clone(),
        start: src.find("fn gone").unwrap(),
        end: src.len(),
        lines: (2, 4),
        name: "gone".into(),
    };
    // A use in keep() blocks it; its own recursion does not.
    a.on_safe_delete_refs(del(), vec![loc(0, 12), loc(2, 3), loc(3, 4)]);
    assert!(matches!(
        a.ai.preview,
        crate::refactor::PreviewState::Closed
    ));
    assert!(
        a.doc.editor.buffer.text().starts_with("1 place")
            || a.doc
                .editor
                .message
                .as_deref()
                .unwrap()
                .contains("still used in 1 place")
    );
    a.switch_to(0);
    a.on_safe_delete_refs(del(), vec![loc(2, 3), loc(3, 4)]);
    let crate::refactor::PreviewState::Open(p) = &a.ai.preview else {
        panic!("no preview");
    };
    assert_eq!(p.files.len(), 1);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn extract_variable_falls_back_to_tree_sitter_and_mv_moves_the_file() {
    let d = disk_dir("extract");
    std::fs::write(d.join("Cargo.toml"), "").unwrap();
    std::fs::write(d.join("a.rs"), "fn f() {\n    g(1 + 2);\n}\n").unwrap();
    let mut a = app("");
    a.open_path(&d.join("a.rs"));
    a.run_command("extract var");
    assert!(a.doc.editor.message.as_deref().unwrap().contains("Select"));
    a.doc.editor.goto(Some(2), Some(12));
    a.doc.editor.anchor = Some(skink_core::Cursor { line: 1, col: 6 });
    a.run_command("extract var three");
    assert_eq!(
        a.doc.editor.buffer.text(),
        "fn f() {\n    let three = 1 + 2;\n    g(three);\n}\n"
    );
    a.run_command("extract fn");
    a.save_now();
    a.run_command("mv src/b.rs");
    assert!(d.join("src/b.rs").exists(), "{:?}", a.doc.editor.message);
    assert!(!d.join("a.rs").exists());
    assert!(a.doc.canon.as_ref().unwrap().ends_with("src/b.rs"));
    std::fs::remove_dir_all(&d).unwrap();
}

#[cfg(unix)]
#[test]
fn a_task_runs_in_a_terminal_and_its_problems_become_diagnostics() {
    let d = disk_dir("task");
    std::fs::create_dir_all(d.join(".vscode")).unwrap();
    std::fs::write(d.join("Cargo.toml"), "").unwrap();
    std::fs::write(d.join("x.c"), "int main() {\n\n  return 0\n}\n").unwrap();
    std::fs::write(
        d.join(".vscode/tasks.json"),
        r#"{"tasks": [{"label": "fake build", "command": "printf", "args": ["x.c:3:11: error: expected ';'\\n"], "problemMatcher": "$gcc"}]}"#,
    )
    .unwrap();
    let mut a = app("");
    a.open_path(&d.join("x.c"));
    a.run_command("task fake build");
    assert!(a.active_is_term(), "{:?}", a.doc.editor.message);
    let t = std::time::Instant::now();
    while a.last_task.is_some() && matches!(a.task_problems, crate::tasks::TaskProblems::None) {
        assert!(t.elapsed().as_secs() < 10, "task did not finish");
        std::thread::sleep(std::time::Duration::from_millis(10));
        a.poll_terminals();
    }
    let x = crate::doc::canonical(&d.join("x.c"));
    let diags = a.all_diags(&x);
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0].range.start.line, 2);
    // Rerun picks the same task.
    a.rerun_task();
    assert_eq!(a.last_task.as_ref().unwrap().label, "fake build");
    std::fs::remove_dir_all(&d).unwrap();
}

#[cfg(unix)]
#[test]
fn terminal_history_selects_the_last_output_and_links_files() {
    let d = disk_dir("termhist");
    std::fs::write(d.join("a.rs"), "one\ntwo\nthree\n").unwrap();
    let script = "printf '\\033]133;A\\007$ \\033]133;B\\007make\\n\\033]133;C\\007a.rs:2:1: error: bad\\nmore\\n\\033]133;D;1\\007\\033]133;A\\007$ '; sleep 5";
    let mut a = app("");
    a.open_terminal_or_report(
        skink_term::CommandSpec::new("sh")
            .args(["-c", script])
            .cwd(&d),
    );
    let t = std::time::Instant::now();
    loop {
        let crate::Tab::Term(p) = &a.tabs[a.active] else {
            panic!()
        };
        if p.term.marks().len() >= 5 {
            break;
        }
        assert!(t.elapsed().as_secs() < 10, "no marks");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let crate::Tab::Term(p) = &a.tabs[a.active] else {
        panic!()
    };
    assert_eq!(
        crate::termtools::exact_last_output(&p.term).as_deref(),
        Some("$ make\na.rs:2:1: error: bad\nmore")
    );
    a.terminal_history(crate::termtools::Focus::LastOutput);
    assert_eq!(
        a.doc.editor.selected_text().as_deref(),
        Some("a.rs:2:1: error: bad\nmore\n")
    );
    a.doc.editor.anchor = None;
    let row = a
        .doc
        .editor
        .buffer
        .text()
        .lines()
        .position(|l| l.starts_with("a.rs"))
        .unwrap();
    a.doc.editor.goto(Some(row + 1), Some(1));
    assert!(a.follow_link());
    assert_eq!(a.doc.editor.cursor.line, 1);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn macros_record_and_replay_keys() {
    let mut a = app("");
    press(&mut a, KeyCode::Char('u'), KeyModifiers::CONTROL);
    assert!(
        screen(&mut a, 60, 4)[3].contains("REC")
            || screen(&mut a, 60, 4).iter().any(|l| l.contains("REC"))
    );
    type_str(&mut a, "ab");
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    press(&mut a, KeyCode::Char('u'), KeyModifiers::CONTROL);
    assert_eq!(a.doc.editor.buffer.text(), "ab\n");
    press(&mut a, KeyCode::Char('j'), KeyModifiers::CONTROL);
    press(&mut a, KeyCode::Char('j'), KeyModifiers::CONTROL);
    assert_eq!(a.doc.editor.buffer.text(), "ab\nab\nab\n");
}

#[test]
fn stopping_a_project_search_keeps_what_was_found() {
    let d = disk_dir("projstop");
    for i in 0..300 {
        std::fs::write(d.join(format!("f{i}.txt")), "needle\n").unwrap();
    }
    let mut a = app("");
    a.search_in(vec![d.clone()], "needle");
    a.stop_project_search();
    assert!(matches!(
        a.search,
        crate::projsearch::SearchJob::Done { .. }
    ));
    assert!(
        a.doc
            .editor
            .buffer
            .text()
            .lines()
            .next()
            .unwrap()
            .ends_with("(stopped)")
    );
    // A new search replaces the old one (and cancels its worker).
    a.search_in(vec![d.clone()], "needle");
    finish_search(&mut a);
    assert!(
        a.doc
            .editor
            .buffer
            .text()
            .starts_with("300 matches in 300 files")
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn session_round_trips_tabs_cursors_splits_and_tree() {
    let d = disk_dir("session");
    let state = d.join("state");
    let proj = d.join("proj");
    std::fs::create_dir_all(proj.join(".git")).unwrap();
    std::fs::write(proj.join("a.txt"), "a1\na2\na3\n").unwrap();
    std::fs::write(proj.join("b.txt"), "b1\nb2\n").unwrap();
    let mut a = app("");
    a.state_dir = Some(state.clone());
    assert!(!a.restore_session(proj.clone()), "nothing saved yet");
    a.set_tree_root(proj.clone(), true);
    a.open_path(&proj.join("a.txt"));
    a.doc.editor.goto(Some(3), Some(2));
    a.split(crate::panes::Axis::Rows);
    a.open_path(&proj.join("b.txt"));
    a.doc.editor.goto(Some(2), Some(1));
    a.shutdown();

    let mut b = app("");
    b.state_dir = Some(state.clone());
    assert!(b.restore_session(proj.clone()));
    // The empty start-up buffer is gone; both files are back.
    let names: Vec<String> = (0..b.tabs.len())
        .filter_map(|i| b.doc_at(i).map(|d| d.title()))
        .collect();
    assert_eq!(names, ["a.txt", "b.txt"]);
    assert!(b.panes.is_split());
    // The focused pane shows b.txt with its cursor; the other shows a.txt.
    assert_eq!(b.doc.title(), "b.txt");
    assert_eq!((b.doc.editor.cursor.line, b.doc.editor.cursor.col), (1, 0));
    b.next_split(1);
    assert_eq!(b.doc.title(), "a.txt");
    assert_eq!((b.doc.editor.cursor.line, b.doc.editor.cursor.col), (2, 1));
    assert!(b.tree().is_some());
    // A file deleted since is skipped, not an error.
    std::fs::remove_file(proj.join("b.txt")).unwrap();
    let saved = b.session_snapshot();
    let mut c = app("");
    c.apply_session(&saved);
    assert_eq!(c.doc.title(), "a.txt");
    assert_eq!(c.doc_count(), 1);
    // Only the user may read the file (it can hold resume commands).
    let file = std::fs::read_dir(state.join("session"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // A damaged file is set aside with a warning, not overwritten later.
    std::fs::write(&file, "{ not json").unwrap();
    let mut e = app("");
    e.state_dir = Some(state.clone());
    assert!(!e.restore_session(proj.clone()));
    assert!(
        e.toasts
            .iter()
            .any(|t| t.text.contains("could not be read"))
    );
    assert!(file.with_extension("json.bad").exists() && !file.exists());
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn folded_block_hides_its_body_and_follows_edits_above() {
    let mut a = app("fn a() {\n    one;\n    two;\n}\nfn b() {}\n");
    press(&mut a, KeyCode::Char('m'), KeyModifiers::ALT); // ToggleFold on line 1
    let s = screen(&mut a, 60, 6);
    assert!(
        s[1].contains("fn a() {") && s[1].contains("2 lines"),
        "{s:?}"
    );
    assert!(
        s[2].contains('}') && !s.iter().any(|l| l.contains("one;")),
        "{s:?}"
    );
    // Down from the header skips the hidden body.
    press(&mut a, KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(a.doc.editor.cursor.line, 3);
    // A new line above moves the fold with it.
    press(&mut a, KeyCode::Home, KeyModifiers::CONTROL);
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let s = screen(&mut a, 60, 7);
    assert!(
        s[2].contains("fn a() {") && s[2].contains("2 lines"),
        "{s:?}"
    );
    assert!(!s.iter().any(|l| l.contains("one;")), "{s:?}");
    // Alt-Shift-M opens everything.
    press(
        &mut a,
        KeyCode::Char('M'),
        KeyModifiers::ALT | KeyModifiers::SHIFT,
    );
    let s = screen(&mut a, 60, 7);
    assert!(s.iter().any(|l| l.contains("one;")), "{s:?}");
}

#[test]
fn agent_dock_opens_on_the_right_and_closes_back_to_the_editor() {
    let mut a = app("text\n");
    a.toggle_agent_dock();
    assert!(a.panes.is_split());
    assert_eq!(
        a.doc.editor.buffer.title().as_deref(),
        Some(crate::ai::PANEL_TITLE)
    );
    let s = screen(&mut a, 100, 6);
    assert!(s[2].starts_with(" 1 text"), "{s:?}");
    a.toggle_agent_dock();
    assert!(!a.panes.is_split());
    assert_eq!(a.doc.editor.buffer.text(), "text\n");
    // A dock closed by hand (Alt-Q) opens again on the next toggle.
    a.toggle_agent_dock();
    press(&mut a, KeyCode::Char('q'), KeyModifiers::ALT);
    a.toggle_agent_dock();
    assert!(a.panes.is_split());
}

#[test]
fn jump_list_goes_back_and_forward_across_files() {
    let d = disk_dir("jumps");
    std::fs::write(d.join("a.txt"), "a1\na2\na3\n").unwrap();
    std::fs::write(d.join("b.txt"), "b1\nb2\n").unwrap();
    let mut a = app("");
    a.open_path(&d.join("a.txt"));
    a.doc.editor.goto(Some(3), Some(2));
    a.jump(&d.join("b.txt"), 1, 0);
    assert_eq!(a.doc.title(), "b.txt");
    press(&mut a, KeyCode::Char('u'), KeyModifiers::ALT);
    assert_eq!(a.doc.title(), "a.txt");
    assert_eq!((a.doc.editor.cursor.line, a.doc.editor.cursor.col), (2, 1));
    press(
        &mut a,
        KeyCode::Char('U'),
        KeyModifiers::ALT | KeyModifiers::SHIFT,
    );
    assert_eq!(a.doc.title(), "b.txt");
    assert_eq!(a.doc.editor.cursor.line, 1);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn added_roots_show_in_the_tree_and_are_searched() {
    let d = disk_dir("roots");
    let (main, other) = (d.join("main"), d.join("other"));
    std::fs::create_dir_all(&main).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(main.join("m.txt"), "needle main\n").unwrap();
    std::fs::write(other.join("o.txt"), "needle other\n").unwrap();
    let mut a = app("");
    a.set_tree_root(main.clone(), true);
    a.add_root(&other.to_string_lossy());
    let names: Vec<String> = a
        .tree()
        .unwrap()
        .nodes
        .iter()
        .map(|n| n.name.clone())
        .collect();
    assert_eq!(names.len(), 3, "{names:?}");
    assert!(names[0] == "m.txt" && names[2] == "o.txt", "{names:?}");
    a.start_project_search("needle");
    finish_search(&mut a);
    let text = a.doc.editor.buffer.text();
    assert!(text.starts_with("2 matches in 2 files"), "{text}");
    assert!(
        text.contains("other/o.txt") || text.contains("other\\o.txt"),
        "{text}"
    );
    a.remove_root(&other.to_string_lossy());
    assert_eq!(a.roots().len(), 1);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn sticky_headers_never_flip_back_while_scrolling() {
    // Owner report: scrolling made the top rows jump down and back.
    let mut src = String::new();
    for m in 0..3 {
        src.push_str(&format!("mod m{m} {{\n    impl S{m} {{\n"));
        for f in 0..4 {
            src.push_str(&format!("        fn f{f}() {{\n            if x {{\n"));
            for l in 0..5 {
                src.push_str(&format!("                let v{l} = {l};\n"));
            }
            src.push_str("            }\n        }\n");
        }
        src.push_str("    }\n}\n");
    }
    let mut a = app(&src);
    let _ = screen(&mut a, 80, 24);
    let mut last = [0usize; 3];
    while a.doc.editor.scroll + 30 < a.doc.editor.buffer.len_lines() {
        a.doc.editor.scroll_by(1);
        let ed = &a.doc.editor;
        let rows = ed
            .folds()
            .visible_from(ed.scroll, 23, ed.buffer.len_lines() - 1);
        let st = a.sticky_lines(&rows, 23);
        assert!(
            st.iter().all(|&l| l < rows[0]),
            "pinned a line on screen: {st:?} at {}",
            rows[0]
        );
        // Each pinned row only moves forward through the file (the old
        // code went 15 -> 18 -> 15 at the top while scrolling down).
        for (i, &l) in st.iter().enumerate() {
            assert!(l >= last[i], "row {i} went back to line {l} at {}", rows[0]);
            last[i] = l;
        }
    }
}

/// Poll until `done` holds (fake adapters answer on their own threads).
fn settle_until(a: &mut App, what: &str, mut done: impl FnMut(&App) -> bool) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !done(a) {
        assert!(
            std::time::Instant::now() < end,
            "timed out waiting for {what}"
        );
        a.poll_background();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn start_fake_debug(a: &mut App, path: &Path, lines: usize) -> skink_dap::fake::Log {
    let (client, log) = skink_dap::fake::start(
        skink_dap::fake::Program {
            path: doc::canonical(path),
            lines,
            fail_launch: false,
            run_in_terminal: false,
        },
        std::sync::Arc::new(|| {}),
    );
    let config = skink_dap::DebugConfig {
        name: "fake".into(),
        adapter_id: "fake".into(),
        adapter: skink_dap::AdapterProcess {
            program: "unused".into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            transport: skink_dap::Transport::Stdio,
        },
        request: skink_dap::RequestKind::Launch,
        arguments: serde_json::json!({}),
    };
    let bps = a
        .debug
        .files
        .iter()
        .map(|f| {
            let specs = f
                .list
                .iter()
                .map(|b| skink_dap::BreakpointSpec {
                    line: b.line,
                    kind: b.kind.clone(),
                })
                .collect();
            (f.path.clone(), specs)
        })
        .collect();
    let s = skink_dap::Session::with_client(client, config, bps, &a.debug.watches);
    a.begin_session(s);
    log
}

#[test]
fn debugging_with_keys_breakpoints_panel_steps_and_inline_values() {
    let d = disk_dir("debug");
    let src = d.join("main.c");
    let text = "int main(void) {\n    int count = 0;\n    count += 1;\n    count += 2;\n    count += 3;\n    return count;\n}\n";
    std::fs::write(&src, text).unwrap();
    let mut a = app("");
    a.set_wake(std::sync::Arc::new(|| {}));
    a.open_path(&src);
    // F9 on line 4 (0-based 3): a breakpoint in the sign column.
    a.doc.editor.goto(Some(4), None);
    press(&mut a, KeyCode::F(9), KeyModifiers::NONE);
    let s = screen(&mut a, 100, 20);
    assert!(s.iter().any(|l| l.starts_with("B4 ")), "{s:?}");
    // A line typed above moves it down with its text.
    a.doc.editor.goto(Some(1), Some(1));
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let _ = screen(&mut a, 100, 20);
    assert_eq!(a.debug.breakpoints_in(&doc::canonical(&src))[0].line, 4);
    press(&mut a, KeyCode::Char('z'), KeyModifiers::CONTROL); // undo the newline
    let _ = screen(&mut a, 100, 20);
    assert_eq!(a.debug.breakpoints_in(&doc::canonical(&src))[0].line, 3);

    start_fake_debug(&mut a, &src, 7);
    settle_until(&mut a, "the stop at the breakpoint", |a| {
        a.stopped_line() == Some(3) && !a.debug.session().unwrap().locals().is_empty()
    });
    assert_eq!(a.doc.editor.cursor.line, 3, "the editor jumped to the stop");
    assert!(matches!(
        a.debug.breakpoints_in(&doc::canonical(&src))[0].state,
        crate::debug::BpState::Verified
    ));
    let s = screen(&mut a, 120, 24);
    // Stopped arrow, inline value of `count`, status line, panel.
    assert!(
        s.iter()
            .any(|l| l.starts_with("@4 ") && l.contains("count = 4")),
        "{s:?}"
    );
    assert!(s.iter().any(|l| l.contains("paused: breakpoint")), "{s:?}");
    let panel = a
        .find_doc(|d| matches!(d.kind, crate::doc::DocKind::Debug(_)))
        .and_then(|i| a.doc_at(i))
        .map(|d| d.editor.buffer.text())
        .unwrap();
    assert!(
        panel.contains("CALL STACK") && panel.contains("count = 4"),
        "{panel}"
    );
    // F10 steps over: stopped one line further, the editor follows.
    press(&mut a, KeyCode::F(10), KeyModifiers::NONE);
    settle_until(&mut a, "the step", |a| a.stopped_line() == Some(4));
    assert_eq!(a.doc.editor.cursor.line, 4);
    // Alt-K while stopped asks the debugger, not the language server.
    a.doc.editor.goto(Some(5), Some(7));
    press(&mut a, KeyCode::Char('k'), KeyModifiers::ALT);
    settle_until(
        &mut a,
        "the hover value",
        |a| matches!(&a.intel.popup, crate::intel::Popup::Info(i) if i.lines == ["count = 5"]),
    );
    // F5 continues to the end.
    press(&mut a, KeyCode::F(5), KeyModifiers::NONE);
    settle_until(&mut a, "the exit", |a| {
        a.debug.session().is_some_and(|s| !s.is_live())
    });
    let s = screen(&mut a, 120, 24);
    assert!(s.iter().any(|l| l.contains("exited 0")), "{s:?}");
    // Without a live session F10 is Quit again (here: nothing dirty, so it
    // closes the file).
    assert!(!a.debug_step(crate::debug::Step::Over));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn clicking_the_sign_column_toggles_a_breakpoint() {
    let d = disk_dir("bpclick");
    let src = d.join("a.py");
    std::fs::write(&src, "x = 1\ny = 2\n").unwrap();
    let mut a = app("");
    a.open_path(&src);
    let _ = screen(&mut a, 60, 10);
    let click = |a: &mut App| {
        a.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: a.areas.main.x,
            row: a.areas.main.y + 1,
            modifiers: KeyModifiers::NONE,
        })
    };
    click(&mut a);
    assert_eq!(a.debug.breakpoints_in(&doc::canonical(&src)).len(), 1);
    assert_eq!(a.debug.breakpoints_in(&doc::canonical(&src))[0].line, 1);
    click(&mut a);
    assert!(a.debug.breakpoints_in(&doc::canonical(&src)).is_empty());
    let _ = std::fs::remove_dir_all(&d);
}

/// The whole UI path against GDB's adapter (skips without gdb 14+ or cc):
/// the default "run prog" configuration, F9, stop, inline values, F5 to exit.
#[test]
fn debugging_a_c_program_with_real_gdb() {
    use std::process::Command;
    let ok = |c: &mut Command| c.output().is_ok_and(|o| o.status.success());
    // Skipped on Windows: MinGW gdb hung CI there (see skink-dap's gdb test).
    if cfg!(windows)
        || !ok(Command::new("gdb").args(["-q", "-batch", "-ex", "python import gdb.dap"]))
        || skink_dap::Adapter::LldbDap.installed()
        || skink_dap::Adapter::CodeLldb.installed()
    {
        eprintln!("needs gdb with DAP as the only native adapter; skipping");
        return;
    }
    let d = disk_dir("gdbui");
    std::fs::write(
        d.join("prog.c"),
        "int main(void) {\n    volatile int x = 41;\n    x = x + 0;\n    int y = x + 1;\n    return y;\n}\n",
    )
    .unwrap();
    if !ok(Command::new("cc")
        .current_dir(&d)
        .args(["-g", "-O0", "-o", "prog", "prog.c"]))
    {
        eprintln!("no C compiler; skipping");
        return;
    }
    let mut a = app("");
    a.set_wake(std::sync::Arc::new(|| {}));
    a.open_path(&d.join("prog.c"));
    a.doc.editor.goto(Some(4), None);
    press(&mut a, KeyCode::F(9), KeyModifiers::NONE);
    a.run_command("debug run prog");
    settle_until(&mut a, "gdb to stop at the breakpoint", |a| {
        a.stopped_line() == Some(3) && !a.debug.session().unwrap().locals().is_empty()
    });
    let s = screen(&mut a, 120, 24);
    assert!(s.iter().any(|l| l.contains("x = 41")), "{s:?}");
    press(&mut a, KeyCode::F(5), KeyModifiers::NONE);
    // F5 again while running leaves a "Running (F6 pauses…)" note...
    press(&mut a, KeyCode::F(5), KeyModifiers::NONE);
    settle_until(&mut a, "the exit", |a| {
        a.debug.session().is_some_and(|s| !s.is_live())
    });
    // ...which must not outlive the session (v1.0 B).
    assert!(
        !a.doc
            .editor
            .message
            .as_deref()
            .unwrap_or("")
            .starts_with("Running"),
        "{:?}",
        a.doc.editor.message
    );
    assert_eq!(
        a.debug.session().unwrap().state(),
        &skink_dap::State::Exited(Some(42))
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn every_key_has_a_typed_fallback_on_the_command_line() {
    // Owner request: when a chord is swallowed (macOS Option, tmux, Windows
    // console), Ctrl-E plus a name does the same thing.
    let mut a = app("work");
    cmd(&mut a, "duplicate");
    assert_eq!(a.doc.editor.buffer.text(), "work\nwork");
    cmd(&mut a, "undo");
    assert_eq!(a.doc.editor.buffer.text(), "work");
    cmd(&mut a, "duplicate-line");
    assert_eq!(a.doc.editor.buffer.text(), "work\nwork");
}

#[test]
fn lsp_status_says_which_server_a_file_gets_and_why() {
    let d = disk_dir("lsppick");
    std::fs::write(d.join("a.dart"), "void main() {}\n").unwrap();
    std::fs::write(d.join("b.go"), "package b\n").unwrap();
    std::fs::write(d.join("c.ex"), "x\n").unwrap();
    let mut a = app("");
    a.apply_settings(
        skink_config::Settings::parse(
            r#"{"lsp.dart": "fvm dart language-server", "lsp.go": false,
                "lsp.elixir": {"command": "elixir-ls", "extensions": ["ex"]}}"#,
        )
        .0,
    );
    let pick = |a: &App, f: &str| a.lsp_pick(&doc::canonical(&d.join(f)));
    assert!(
        pick(&a, "a.dart").contains("from settings.json")
            && pick(&a, "a.dart").contains("fvm dart")
    );
    assert!(pick(&a, "b.go").contains("turned off"));
    assert!(pick(&a, "c.ex").starts_with("elixir (elixir)"));
    assert!(
        pick(&a, "a.dart").contains("not found on PATH") || pick(&a, "a.dart").contains("-> /")
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[cfg(unix)]
#[test]
fn terminal_tabs_get_prompt_marks_and_the_exact_last_output() {
    // Owner: shell integration in Skink's own terminals, rc files untouched.
    let shell = skink_term::CommandSpec::default_shell().program;
    if skink_term::Shell::of(&shell).is_none() {
        return; // sh or an unknown shell: nothing to integrate
    }
    let home = disk_dir("si-home");
    std::fs::write(home.join(".bashrc"), "PS1='$ '\n").unwrap();
    std::fs::write(home.join(".zshrc"), "PS1='%% '\n").unwrap();
    let mut a = app("");
    a.state_dir = Some(home.join("state"));
    let spec = skink_term::CommandSpec::default_shell()
        .cwd(&home)
        .env("HOME", home.to_string_lossy().into_owned());
    a.open_terminal(spec).unwrap();
    let Some(Tab::Term(p)) = a.tabs.get(a.active) else {
        panic!("no terminal tab")
    };
    assert!(
        matches!(p.integration, skink_term::Integration::Injected(_)),
        "{:?}",
        p.integration
    );
    let t = &p.term;
    let wait = |f: &dyn Fn() -> bool| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !f() && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    wait(&|| !t.marks().is_empty());
    t.write_input(b"echo MARKED_OUTPUT\r").unwrap();
    wait(&|| crate::termtools::exact_last_output(t).is_some_and(|o| o.contains("MARKED_OUTPUT\n")));
    let out = crate::termtools::exact_last_output(t).unwrap_or_default();
    assert!(
        out.contains("echo MARKED_OUTPUT") && out.contains("MARKED_OUTPUT"),
        "{out:?}"
    );
    let _ = t.kill();
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn project_settings_and_language_sections_apply_per_file() {
    let d = disk_dir("projset");
    std::fs::create_dir_all(d.join(".git")).unwrap();
    std::fs::create_dir_all(d.join(".skink")).unwrap();
    std::fs::write(
        d.join(".skink/settings.json"),
        r#"{"autoclose": false, "[rust]": {"tabsize": 2}}"#,
    )
    .unwrap();
    let cfg = d.join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("settings.json"), r#"{"tabsize": 8}"#).unwrap();
    std::fs::write(d.join("a.rs"), "fn a() {}\n").unwrap();
    std::fs::write(d.join("b.txt"), "b\n").unwrap();
    let mut a = app("");
    a.config_dir = Some(cfg);
    a.set_tree_root(d.clone(), true);
    assert!(a.load_user_config().is_empty());
    a.open_path(&d.join("a.rs"));
    assert_eq!(
        (a.doc.editor.tab_width, a.doc.editor.auto_pairs),
        (2, false)
    );
    a.open_path(&d.join("b.txt"));
    assert_eq!(
        (a.doc.editor.tab_width, a.doc.editor.auto_pairs),
        (8, false)
    );
    // :settings project opens the file; saving it re-applies.
    cmd(&mut a, "settings project");
    assert_eq!(
        a.doc.canon.as_deref(),
        Some(doc::canonical(&d.join(".skink/settings.json")).as_path())
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn config_files_show_their_problems_and_complete_keys() {
    let d = disk_dir("cfgcheck");
    let cfg = d.join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(
        cfg.join("settings.json"),
        "{\n  \"tabsize\": 99,\n  \"sytax\": true\n}\n",
    )
    .unwrap();
    std::fs::write(
        cfg.join("bindings.json"),
        "{\n  \"Ctrl-q\": \"Quitt\",\n  \"Hyper-x\": \"Save\"\n}\n",
    )
    .unwrap();
    let mut a = app("");
    a.config_dir = Some(cfg.clone());
    a.state_dir = Some(d.join("state"));
    // The typo does not take Ctrl-Q away (it was bound to nothing).
    let errs = a.load_user_config();
    assert!(
        errs.iter().any(|e| e.contains("\"Quitt\" (default kept)")),
        "{errs:?}"
    );
    let ctrl_q = skink_config::parse_key("Ctrl-q").unwrap();
    assert_eq!(a.keymap.command(&ctrl_q), Some("Quit"));
    a.open_path(&cfg.join("settings.json"));
    a.check_config_doc();
    let p = a.doc.canon.clone().unwrap();
    let msgs: Vec<(usize, String)> = a
        .all_diags(&p)
        .into_iter()
        .map(|g| (g.range.start.line, g.message))
        .collect();
    assert_eq!(
        msgs,
        [
            (1, "tabsize must be 1-16".to_owned()),
            (
                2,
                "unknown setting \"sytax\" (did you mean \"syntax\"?)".to_owned()
            )
        ]
    );
    assert!(d.join("state/schema/settings.schema.json").is_file());
    // Key completion inside the key string.
    a.doc.editor.goto(Some(3), Some(3));
    type_str(&mut a, "\"inl");
    a.request_completion(crate::intel::Trigger::Manual);
    let crate::intel::Popup::Completion(c) = &a.intel.popup else {
        panic!("no completion list")
    };
    let labels: Vec<&str> = c
        .ranked
        .iter()
        .map(|&i| c.items[i].label.as_str())
        .collect();
    assert!(
        labels.contains(&"inlayhints") && labels.contains(&"inlineblame"),
        "{labels:?}"
    );
    assert!(a.accept_completion());
    assert!(
        a.doc.editor.buffer.line_text(2).contains("\"inlayhints"),
        "{:?}",
        a.doc.editor.buffer.line_text(2)
    );
    // Saving broken JSON says so at once, on a line that exists.
    press(&mut a, KeyCode::End, KeyModifiers::CONTROL);
    press(&mut a, KeyCode::Backspace, KeyModifiers::NONE); // the final newline
    press(&mut a, KeyCode::Backspace, KeyModifiers::NONE); // and "}"
    press(&mut a, KeyCode::Char('s'), KeyModifiers::CONTROL);
    a.check_config_doc(); // the event loop does this after each input
    let msg = a.doc.editor.message.clone().unwrap_or_default();
    assert!(
        msg.starts_with("settings.json:") && msg.contains("not valid JSON"),
        "{msg}"
    );
    let lines = a.doc.editor.buffer.len_lines();
    assert!(a.all_diags(&p).iter().all(|g| g.range.start.line < lines));
    // bindings.json: unknown action and key name.
    a.open_path(&cfg.join("bindings.json"));
    a.check_config_doc();
    let p = a.doc.canon.clone().unwrap();
    let msgs: Vec<String> = a.all_diags(&p).into_iter().map(|g| g.message).collect();
    assert!(
        msgs.iter().any(|m| m.contains("unknown action \"Quitt\"")),
        "{msgs:?}"
    );
    assert!(
        msgs.iter()
            .any(|m| m.contains("unknown key name \"Hyper-x\"")),
        "{msgs:?}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn theme_picker_previews_and_esc_restores() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let d = disk_dir("themes");
    let mut a = app("");
    a.config_dir = Some(d.clone());
    let night = a.theme;
    cmd(&mut a, "theme");
    assert!(matches!(&a.overlay, Overlay::Picker(_)));
    a.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_ne!(a.theme.bg, night.bg, "moving the selection previews");
    a.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(a.theme, night, "Esc puts the old theme back");
    // Typing narrows; Enter keeps the pick.
    cmd(&mut a, "theme");
    type_str(&mut a, "latte");
    a.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!a.theme.dark && a.theme.bg == (0xef, 0xf1, 0xf5));
    // The pick is kept in settings.json (a restart keeps it), comments and
    // all; loading it again gives the same theme.
    let saved = std::fs::read_to_string(d.join("settings.json")).unwrap();
    assert!(saved.contains("latte") && saved.contains("//"), "{saved}");
    a.theme = night;
    assert!(a.load_user_config().is_empty());
    assert_eq!(a.theme.bg, (0xef, 0xf1, 0xf5));
    // The setting; a bad name keeps the theme and says why.
    std::fs::write(d.join("settings.json"), r#"{"colorscheme": "gruvbox"}"#).unwrap();
    assert!(a.load_user_config().is_empty());
    assert_eq!(a.theme.bg, (0x28, 0x28, 0x28));
    std::fs::write(d.join("settings.json"), r#"{"colorscheme": "nope"}"#).unwrap();
    a.load_user_config();
    assert_eq!(a.theme.bg, (0x28, 0x28, 0x28));
    assert!(
        a.doc
            .editor
            .message
            .as_deref()
            .unwrap_or("")
            .contains("no theme \"nope\"")
    );
    // "auto" follows the terminal's answer.
    std::fs::write(d.join("settings.json"), r#"{"colorscheme": "auto"}"#).unwrap();
    a.load_user_config();
    a.set_appearance(crate::theme::Appearance::Light);
    assert_eq!(a.theme.bg, (0xe1, 0xe2, 0xe7));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn keymap_presets_sit_under_bindings_json_and_bindings_shows_conflicts() {
    let d = disk_dir("keymaps");
    std::fs::write(d.join("settings.json"), r#"{"keymap": "vscode"}"#).unwrap();
    std::fs::write(
        d.join("bindings.json"),
        "{\n  \"F12\": \"ToggleTerminal\",\n  \"Ctrl-q\": \"Save\",\n  \"CtrlQ\": \"Quit\"\n}\n",
    )
    .unwrap();
    let mut a = app("");
    a.config_dir = Some(d.clone());
    assert!(a.load_user_config().is_empty());
    let key = |a: &App, k: &str| {
        a.keymap
            .command(&skink_config::parse_key(k).unwrap())
            .map(str::to_owned)
    };
    assert_eq!(
        key(&a, "Ctrl-p").as_deref(),
        Some("QuickOpen"),
        "the preset"
    );
    assert_eq!(
        key(&a, "F12").as_deref(),
        Some("ToggleTerminal"),
        "bindings.json wins"
    );
    cmd(&mut a, "bindings");
    let p = a.doc.canon.clone().unwrap();
    let msgs: Vec<String> = a.all_diags(&p).into_iter().map(|g| g.message).collect();
    assert!(
        msgs.contains(&"F12 replaces GotoDefinition (the vscode keymap)".to_owned()),
        "{msgs:?}"
    );
    assert!(
        msgs.contains(&"Ctrl-q replaces Quit (the default)".to_owned()),
        "{msgs:?}"
    );
    assert!(
        msgs.contains(&"CtrlQ is the same key as Ctrl-q: only the last one counts".to_owned()),
        "{msgs:?}"
    );
    assert!(
        a.doc
            .editor
            .message
            .as_deref()
            .unwrap_or("")
            .starts_with("2 replace a vscode key, 1 repeat")
    );
    // Back to Micro's keys.
    std::fs::write(d.join("settings.json"), r#"{"keymap": "micro"}"#).unwrap();
    a.load_user_config();
    assert_eq!(key(&a, "Ctrl-p").as_deref(), Some("FindPrevious"));
    let _ = std::fs::remove_dir_all(&d);
}

/// Every popup / split / fold state draws at absurd sizes without a panic
/// and never puts the cursor off screen (v1.0 finding: prompts at 1-2 rows).
#[test]
fn every_state_renders_at_odd_sizes_with_the_cursor_on_screen() {
    let text = "fn main() {\n    let 日本 = \"👨‍👩‍👧\";\n\tif x {\n        y();\n    }\n}\n".repeat(30);
    let states: &[&dyn Fn(&mut App)] = &[
        &|_| {},
        &|a| press(a, KeyCode::F(1), KeyModifiers::NONE),
        &|a| press(a, KeyCode::Char('p'), KeyModifiers::ALT),
        &|a| press(a, KeyCode::Char('e'), KeyModifiers::CONTROL),
        &|a| {
            press(a, KeyCode::Char('f'), KeyModifiers::CONTROL);
            type_str(a, "let");
        },
        &|a| press(a, KeyCode::Char('r'), KeyModifiers::CONTROL),
        &|a| cmd(a, "help"),
        &|a| cmd(a, "vsplit"),
        &|a| {
            cmd(a, "vsplit");
            cmd(a, "hsplit");
            cmd(a, "vsplit");
        },
        &|a| press(a, KeyCode::Char('b'), KeyModifiers::CONTROL),
        &|a| cmd(a, "foldall"),
        &|a| {
            press(a, KeyCode::Char('d'), KeyModifiers::CONTROL);
            press(a, KeyCode::Char('d'), KeyModifiers::CONTROL);
        },
        &|a| cmd(a, "zoom"),
        &|a| {
            for _ in 0..30 {
                cmd(a, "open");
            }
        },
        &|a| a.toast(crate::nav::Level::Warn, "日本語".repeat(40)),
        &|a| cmd(a, "goto 100"),
    ];
    let sizes = [
        (1, 1),
        (2, 1),
        (1, 2),
        (2, 80),
        (80, 2),
        (200, 5),
        (5, 200),
        (3, 3),
        (10, 4),
        (12, 3),
        (20, 6),
        (250, 60),
        (7, 7),
        (30, 1),
        (1, 30),
    ];
    for (si, st) in states.iter().enumerate() {
        for &(w, h) in &sizes {
            let mut a = app(&text);
            st(&mut a);
            let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
            t.draw(|f| a.render(f)).unwrap();
            let c = t.get_cursor_position().unwrap();
            assert!(c.x < w && c.y < h, "state {si} at {w}x{h}: cursor {c:?}");
        }
    }
}

#[test]
fn replace_with_quoted_spaces_through_the_command_line() {
    let mut a = app("a b x a b");
    cmd(&mut a, r#"replace "a b" "c d""#);
    assert_eq!(a.doc.editor.buffer.text(), "c d x c d");
}

#[test]
fn a_long_tree_root_keeps_its_last_folder_visible() {
    // v1.0 finding: the root line was cut at the border with no `…`,
    // keeping the least useful start of the path.
    let d = disk_dir("a-very-long-folder-name-for-the-tree-root/project-tail");
    let mut a = app("");
    a.set_tree_root(d.clone(), true);
    let rows = screen(&mut a, 100, 10);
    let head = rows.iter().find(|r| r.contains('…')).expect("cut root row");
    assert!(head.contains("project-tail"), "{head:?}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn wide_and_long_toasts_fit_with_an_ellipsis() {
    // v1.0 finding: toast width counted chars (CJK overflowed) and a long
    // toast was cut at the edge with no `…`.
    let mut a = app("x\n");
    a.toast(crate::nav::Level::Info, "日本語のテキスト ".repeat(8));
    let rows = screen(&mut a, 50, 10);
    let row = rows.iter().find(|r| r.contains('日')).expect("toast row");
    assert!(row.contains('…'), "{row:?}");
    // One symbol per cell (a wide char's second cell reads as a space).
    assert!(row.chars().count() <= 50, "{row:?}");
}

#[test]
fn control_characters_in_files_are_drawn_as_pictures_not_sent_raw() {
    // v1.0 finding: a file with ESC[31m coloured the terminal (and could
    // send OSC 52 or ring the bell).
    let mut a = app("control \x01\x07\x1b[31mred\x1b]52;c;eA==\x07 \u{9b}x\x7f\n");
    let rows = screen(&mut a, 60, 8);
    assert!(
        rows.iter().all(|r| !r.chars().any(|c| c.is_control())),
        "{rows:?}"
    );
    assert!(
        rows[1].contains("control ␁␇␛[31mred␛]52;c;eA==␇ �x␡"),
        "{:?}",
        rows[1]
    );
    // The cursor lands after the pictures, one cell each.
    press(&mut a, KeyCode::End, KeyModifiers::NONE);
    let col = a.doc.editor.cursor.col;
    assert_eq!(
        crate::text::display_col(&a.doc.editor.buffer.line_text(0), col, 4),
        34
    );
}

#[test]
fn the_status_line_names_a_file_relative_to_the_working_folder() {
    // v1.0 B: files opened by :conflicts / the tree showed their absolute
    // path, those from the command line a short one.
    let mut a = app("");
    let abs = std::env::current_dir().unwrap().join("Cargo.toml");
    a.open_path(&abs);
    let s = screen(&mut a, 100, 6);
    let status = s.iter().find(|l| l.contains("EDIT")).unwrap();
    assert!(status.contains(" Cargo.toml"), "{status:?}");
    assert!(!status.contains(&*abs.to_string_lossy()), "{status:?}");
}

#[test]
fn a_long_status_message_is_cut_and_keeps_the_cursor_position() {
    // v1.0 B: a long debug/LSP message ran into "LF  c  5:6" and pushed it
    // off the line, with no ellipsis.
    let mut a = app("text");
    a.doc.editor.message = Some(format!("debug failed: {}", "x".repeat(200)));
    let s = screen(&mut a, 80, 8);
    let status = s.iter().find(|l| l.contains("debug failed")).unwrap();
    assert!(status.contains('\u{2026}'), "{status:?}");
    assert!(status.trim_end().ends_with("1:1"), "{status:?}");
}

#[cfg(unix)]
#[test]
fn an_exited_terminal_shows_its_exit_code() {
    // v1.0 B: `exit 3` said only "exited", as for success.
    let mut a = app("text");
    a.open_terminal(CommandSpec::new("sh").args(["-c", "exit 3"]))
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !a.active_term().is_some_and(|p| p.exited()) && std::time::Instant::now() < deadline {
        a.poll_terminals();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let s = screen(&mut a, 90, 10);
    assert!(
        s.iter()
            .any(|l| l.contains("exited 3: Enter or r restarts")),
        "{s:?}"
    );
}

#[test]
fn comparing_two_files_copies_changes_across_and_saves() {
    // v1.1: `skink --diff A B` / `:diff OTHER` / git difftool.
    let d = disk_dir("compare");
    let (l, r) = (d.join("left.txt"), d.join("right.txt"));
    std::fs::write(&l, "one\ntwo\nthree\nfour\n").unwrap();
    std::fs::write(&r, "one\nTWO\nthree\nfour\nfive\n").unwrap();
    let mut a = app("");
    a.open_compare_at_start(&l, &r).unwrap();
    assert_eq!(a.doc_count(), 1, "the comparison is the only tab");
    let s = screen(&mut a, 100, 12);
    assert!(
        s.iter()
            .any(|x| x.contains("left.txt") && x.contains("right.txt")),
        "{s:?}"
    );
    assert!(
        a.doc
            .editor
            .message
            .as_deref()
            .is_some_and(|m| m.starts_with("2 changes"))
    );
    // n goes to the first change, > makes the right side say "two".
    press(&mut a, KeyCode::Char('n'), KeyModifiers::NONE);
    press(&mut a, KeyCode::Char('>'), KeyModifiers::NONE);
    let ri = a
        .find_doc(|x| x.canon == Some(crate::doc::canonical(&r)))
        .unwrap();
    let rd = a.doc_at(ri).unwrap();
    assert_eq!(rd.editor.buffer.text(), "one\ntwo\nthree\nfour\nfive\n");
    assert!(rd.editor.buffer.is_dirty(), "unsaved until s");
    assert_eq!(
        std::fs::read_to_string(&r).unwrap(),
        "one\nTWO\nthree\nfour\nfive\n"
    );
    // The next change ("five") only exists on the right: < copies it left.
    press(&mut a, KeyCode::Char('n'), KeyModifiers::NONE);
    press(&mut a, KeyCode::Char('<'), KeyModifiers::NONE);
    press(&mut a, KeyCode::Char('s'), KeyModifiers::NONE);
    assert_eq!(
        std::fs::read_to_string(&l).unwrap(),
        "one\ntwo\nthree\nfour\nfive\n"
    );
    assert_eq!(
        std::fs::read_to_string(&r).unwrap(),
        "one\ntwo\nthree\nfour\nfive\n"
    );
    assert_eq!(
        a.doc.editor.message.as_deref(),
        Some("Saved left.txt and right.txt: the files are now the same")
    );
    // An edit made in a side's tab shows when the comparison comes back.
    let cmp = a.active;
    a.open_path(&r);
    a.doc.editor.insert_text("zero\n");
    a.switch_to(cmp);
    assert!(
        a.doc
            .editor
            .message
            .as_deref()
            .is_some_and(|m| m.starts_with("1 change"))
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[cfg(unix)]
#[test]
fn a_finished_terminal_restarts_in_its_own_tab() {
    // v1.1: Enter on a finished terminal runs it again; other keys close.
    let d = std::env::temp_dir().join(format!("skink-restart-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let log = d.join("runs.txt");
    let mut a = app("text");
    let cmd = format!("echo run >> '{}'", log.display());
    a.open_terminal(
        CommandSpec::new("sh")
            .args(["-c", cmd.as_str()])
            .cwd(d.clone()),
    )
    .unwrap();
    let tabs = a.tabs.len();
    let idx = a.active;
    let wait_exit = |a: &mut App| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !a.active_term().is_some_and(|p| p.exited()) && std::time::Instant::now() < deadline {
            a.poll_terminals();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(a.active_term().is_some_and(|p| p.exited()), "it finished");
    };
    wait_exit(&mut a);
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        (a.tabs.len(), a.active),
        (tabs, idx),
        "same tab, same place"
    );
    wait_exit(&mut a);
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "run\nrun\n");
    press(&mut a, KeyCode::Char('x'), KeyModifiers::NONE);
    assert_eq!(a.tabs.len(), tabs - 1, "any other key closes it");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn an_agent_that_downloads_is_never_started_without_asking() {
    // v1.0: random keys reached the agent, which ran `npx -y` and fetched
    // 186 MB. Now Skink asks first, once per command.
    let d = std::env::temp_dir().join(format!("skink-agent-dl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut a = app("text");
    a.state_dir = Some(d.clone());
    a.settings.ai.agent = skink_config::AgentChoice::Command(vec![
        "npx".into(),
        "-y".into(),
        "@example/never-installed-agent".into(),
    ]);
    a.panel_send("hello");
    let asked = |a: &App| {
        matches!(&a.overlay, crate::Overlay::Prompt(p)
            if matches!(&p.kind, prompt::PromptKind::Choice(prompt::Choice::AgentDownload { .. })))
    };
    assert!(asked(&a), "asks before downloading");
    assert!(
        matches!(a.ai.conn, crate::ai::Conn::Failed(_)),
        "nothing started"
    );
    press(&mut a, KeyCode::Char('n'), KeyModifiers::NONE);
    assert!(!asked(&a));
    assert!(
        matches!(a.ai.conn, crate::ai::Conn::Failed(_)),
        "a no starts nothing"
    );
    // A yes is remembered for that command only.
    a.answer_agent_download("x", "npx -y @example/never-installed-agent", true);
    assert!(a.download_allowed("npx -y @example/never-installed-agent"));
    assert!(!a.download_allowed("npx -y @example/other"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_split_escape_sequence_types_nothing() {
    // v1.0: Escape then F8 on a legacy terminal typed "[19~" into the file
    // when the ESC was read on its own.
    let mut a = app("");
    for c in [
        KeyCode::Esc,
        KeyCode::Char('['),
        KeyCode::Char('1'),
        KeyCode::Char('9'),
        KeyCode::Char('~'),
    ] {
        press(&mut a, c, KeyModifiers::NONE);
    }
    press(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    for c in ['O', 'P'] {
        press(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    assert_eq!(a.doc.editor.buffer.text(), "");
    // Typed by hand (after the window), `[` is text.
    press(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    std::thread::sleep(std::time::Duration::from_millis(60));
    press(&mut a, KeyCode::Char('['), KeyModifiers::NONE);
    press(&mut a, KeyCode::Char('x'), KeyModifiers::NONE);
    assert!(a.doc.editor.buffer.text().starts_with("[x"));
}

#[test]
fn toasts_leave_the_first_lines_of_a_file_visible() {
    // v1.0: "No grammar for .zig: :install zig" sat over line 1, the first
    // thing a user reads in a newly opened file.
    let text: String = (1..=30)
        .map(|i| format!("line {i} {}\n", "x".repeat(70)))
        .collect();
    let mut a = app(&text);
    a.toast(crate::nav::Level::Info, "No grammar for .zig: :install zig");
    let s = screen(&mut a, 100, 20);
    let first = s
        .iter()
        .position(|l| l.contains("line 1 "))
        .expect("line 1 shown");
    assert!(s[first].contains(&"x".repeat(70)), "{:?}", s[first]);
    let toast = s
        .iter()
        .position(|l| l.contains("No grammar"))
        .expect("toast shown");
    assert!(toast > first + 5, "toast at row {toast}: {s:#?}");
}

#[test]
fn inline_blame_never_covers_code() {
    // v1.0: the blame text was put at the line end, before a fold's
    // "N lines" label and inlay hints, and ran past the pane into the code
    // of long lines.
    let mut a = app("fn main() {\n    one();\n    two();\n}\nshort\n");
    a.settings.inline_blame = true;
    let blame = crate::git::Blame {
        commits: vec![crate::git::Commit {
            hash: "abc123".into(),
            author: "Ann".into(),
            time: crate::git::now() - 3600,
            summary: "first".into(),
        }],
        lines: vec![0; 5],
    };
    let rev = a.doc.editor.buffer.revision();
    a.doc.git.blame = crate::gitui::BlameState::Ready {
        rev,
        blame: Box::new(blame),
    };
    // On a folded header the label comes first, then the blame.
    a.doc.editor.toggle_fold_at(0);
    let s = screen(&mut a, 80, 8);
    let row = s.iter().find(|l| l.contains("fn main")).unwrap();
    let (fold, who) = (row.find("lines").expect(row), row.find("Ann").expect(row));
    assert!(fold < who, "{row:?}");
    // A line too long for the pane: no blame over the text.
    a.doc.editor.toggle_fold_at(0);
    let long = format!("{}\n", "y".repeat(200));
    a.doc.editor.buffer = skink_core::Buffer::from_text(&long);
    let rev = a.doc.editor.buffer.revision();
    if let crate::gitui::BlameState::Ready { rev: r, .. } = &mut a.doc.git.blame {
        *r = rev;
    }
    let s = screen(&mut a, 60, 6);
    assert!(!s.iter().any(|l| l.contains("Ann")), "{s:#?}");
}

#[test]
fn f1_in_the_palette_opens_help_on_that_command() {
    // v1.0: palette entries had no way to their help page.
    let mut a = app("text");
    a.open_palette();
    for c in "toggle comment".chars() {
        press(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    press(&mut a, KeyCode::F(1), KeyModifiers::NONE);
    assert!(matches!(a.overlay, crate::Overlay::None));
    let s = screen(&mut a, 100, 21);
    assert!(s[0].contains("Help"), "{s:#?}");
    assert!(
        s.iter().any(|l| l.to_lowercase().contains("comment")),
        "{s:#?}"
    );
}

#[test]
fn soft_wrap_shows_long_lines_in_rows_and_clicks_land_in_them() {
    // v1.1: soft wrap. A 30-wide screen, gutter " 2 " = 4: 26 text cells,
    // wrapping at 25.
    let long = "alpha beta gamma delta epsilon zeta eta theta iota kappa";
    let mut a = app(&format!("{long}\nshort\n"));
    cmd(&mut a, "wrap");
    let s = screen(&mut a, 30, 10);
    let text = s.join(
        "
",
    );
    for w in long.split(' ') {
        assert!(text.contains(w), "every word is on screen: {s:?}");
    }
    assert!(
        s.iter().any(|l| l.contains('\u{21aa}')),
        "continued rows are marked: {s:?}"
    );
    // Down moves to the next row of the same line, not the next line.
    press(&mut a, KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(a.doc.editor.cursor.line, 0);
    assert!(a.doc.editor.cursor.col > 0);
    // A click on the second row lands in the line's second row.
    let r2 = s.iter().position(|l| l.contains('\u{21aa}')).unwrap() as u16;
    a.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: a.gutter_width() as u16,
        row: r2,
        modifiers: KeyModifiers::NONE,
    });
    let second = a.doc.editor.line_rows(0)[1].start;
    assert_eq!(
        (a.doc.editor.cursor.line, a.doc.editor.cursor.col),
        (0, second)
    );
    // `:set nosoftwrap` goes back to one row per line.
    cmd(&mut a, "set nosoftwrap");
    let s = screen(&mut a, 30, 10);
    assert!(!s.iter().any(|l| l.contains('\u{21aa}')), "{s:?}");
    assert!(s.iter().any(|l| l.contains("short")), "{s:?}");
}

#[test]
fn soft_wrap_follows_the_setting_per_language() {
    let mut a = app("");
    let (s, errs) = skink_config::Settings::parse(r#"{"[markdown]": {"softwrap": true}}"#);
    assert!(errs.is_empty(), "{errs:?}");
    a.apply_settings(s);
    let p = std::env::temp_dir().join(format!("skink-wrap-{}.md", std::process::id()));
    std::fs::write(&p, format!("{}\n", "word ".repeat(30))).unwrap();
    a.open_path(&p);
    let s = screen(&mut a, 40, 10);
    let _ = std::fs::remove_file(&p);
    assert!(
        s.iter().any(|l| l.contains('\u{21aa}')),
        "markdown wraps: {s:?}"
    );
}

#[test]
fn a_huge_file_opens_read_only_from_disk_and_can_be_searched() {
    // v1.1: the large-file view (the size limit is env-tunable; here the
    // store is opened directly so tests never share an env var).
    let p = std::env::temp_dir().join(format!("skink-huge-{}.log", std::process::id()));
    let text: String = (1..=3000).map(|i| format!("entry {i} ok\n")).collect();
    std::fs::write(&p, &text).unwrap();
    let mut a = app("");
    a.add_doc(Editor::new(Buffer::open_disk(&p).unwrap()), true);
    let t = a.doc.editor.buffer.disk_text().unwrap();
    assert!(t.wait(std::time::Duration::from_secs(10)));
    assert_eq!(a.doc.size, crate::disk::SizeClass::Huge);
    let s = screen(&mut a, 80, 10);
    assert!(s.iter().any(|l| l.contains("entry 1 ok")), "{s:?}");
    assert!(s.iter().any(|l| l.contains("from disk")), "{s:?}");
    // Read-only, out loud.
    type_str(&mut a, "x");
    assert!(
        a.doc
            .editor
            .message
            .as_deref()
            .is_some_and(|m| m.contains("large-file view")),
        "{:?}",
        a.doc.editor.message
    );
    // Go to a line, then find the next match.
    cmd(&mut a, "2500");
    let s = screen(&mut a, 80, 10);
    assert!(s.iter().any(|l| l.contains("entry 2500 ok")), "{s:?}");
    assert!(a.doc.editor.find("entry 2999 ", true));
    assert_eq!(a.doc.editor.cursor.line, 2998);
    // Copying a small selection works.
    assert!(a.doc.editor.copy());
    assert_eq!(a.doc.editor.clipboard, "entry 2999 ");
    let _ = std::fs::remove_file(&p);
}

#[test]
fn a_big_file_loads_in_the_background_and_lands_on_its_line() {
    let p = std::env::temp_dir().join(format!("skink-bg-{}.txt", std::process::id()));
    let text: String = (1..=500).map(|i| format!("row {i}\n")).collect();
    std::fs::write(&p, &text).unwrap();
    let mut a = app("");
    a.add_doc(Editor::new(Buffer::loading(&p)), true);
    a.load_live_in_background((Some(300), None));
    let s = screen(&mut a, 80, 10);
    assert!(s.iter().any(|l| l.contains("Loading")), "{s:?}");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while matches!(a.doc.load, crate::bigfile::Load::Loading { .. }) {
        assert!(std::time::Instant::now() < until, "load finished in time");
        std::thread::sleep(std::time::Duration::from_millis(5));
        a.poll_loads();
    }
    assert_eq!(a.doc.editor.buffer.text(), text);
    assert_eq!(a.doc.editor.cursor.line, 299);
    assert!(!a.doc.editor.buffer.is_read_only());
    let _ = std::fs::remove_file(&p);
}

#[test]
fn files_open_by_size() {
    use crate::bigfile::{Plan, plan_for};
    assert_eq!(plan_for(10, 100, 1000), Plan::Now);
    assert_eq!(plan_for(100, 100, 1000), Plan::Background { bytes: 100 });
    assert_eq!(plan_for(5000, 100, 1000), Plan::Disk { bytes: 5000 });
}

#[test]
fn a_latin1_file_shows_its_encoding_and_can_be_converted_or_reopened() {
    let dir = std::env::temp_dir().join(format!("skink-ui-enc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("caf.txt");
    std::fs::write(&p, b"Le caf\xE9 est tr\xE8s bon, d\xE9j\xE0 l'\xE9t\xE9\n").unwrap();
    let mut a = app("");
    a.open_path(&p);
    let s = screen(&mut a, 100, 6);
    let status = s.iter().find(|l| l.contains("EDIT")).unwrap();
    assert!(status.contains("windows-1252"), "{status:?}");
    cmd(&mut a, "encoding");
    assert!(
        a.doc
            .editor
            .message
            .as_deref()
            .unwrap_or_default()
            .contains("windows-1252"),
        "{:?}",
        a.doc.editor.message
    );
    // Guessed wrong? Read it again as another encoding.
    cmd(&mut a, "reopen koi8-r");
    assert_eq!(a.doc.editor.buffer.encoding().name(), "KOI8-R");
    cmd(&mut a, "reopen latin1");
    assert!(a.doc.editor.buffer.line_text(0).starts_with("Le caf\u{e9}"));
    // Convert to UTF-8 and save.
    cmd(&mut a, "encoding utf-8");
    a.run_chain("Save");
    let saved = std::fs::read_to_string(&p).unwrap();
    assert!(saved.starts_with("Le caf\u{e9}"), "{saved:?}");
    cmd(&mut a, "encoding no-such");
    assert!(
        a.doc
            .editor
            .message
            .as_deref()
            .unwrap_or_default()
            .contains("Unknown")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn folding_uses_the_servers_ranges_and_indentation_elsewhere() {
    let (mut a, d) = intel_app(
        "lspfold",
        "// #region setup\nlet a = 1;\nlet b = 2;\n// #endregion\nfn f() {\n    body;\n}\n",
    );
    screen(&mut a, 80, 12); // a frame asks for the ranges
    settle(&mut a);
    assert!(matches!(
        a.doc.editor.folds().source(),
        skink_core::fold::FoldSource::Server { .. }
    ));
    a.doc.editor.goto(Some(1), Some(1));
    a.toggle_fold();
    let closed = a.doc.editor.folds().closed().to_vec();
    assert_eq!(
        (closed[0].header, closed[0].end),
        (0, 3),
        "the server's region"
    );
    // A line the server has no range for still folds by indentation.
    a.doc.editor.unfold_all();
    a.doc.editor.goto(Some(5), Some(1));
    a.toggle_fold();
    let closed = a.doc.editor.folds().closed().to_vec();
    assert_eq!((closed[0].header, closed[0].end), (4, 5));
    // Ranges follow edits made after they arrived: a line typed above the
    // region moves it down.
    a.doc.editor.unfold_all();
    a.doc.editor.goto(Some(1), Some(1));
    type_str(&mut a, "\n");
    assert_eq!(
        a.doc.editor.fold_range_at(1).map(|f| (f.header, f.end)),
        Some((1, 4))
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[cfg(unix)]
#[test]
fn a_projects_virtualenv_reaches_terminals_and_env_shows_it() {
    let d = disk_dir("venv");
    std::fs::write(d.join("pyproject.toml"), "[project]\nname = 'x'\n").unwrap();
    std::fs::create_dir_all(d.join(".venv/bin")).unwrap();
    std::fs::write(d.join(".venv/pyvenv.cfg"), "home = /usr/bin\n").unwrap();
    std::fs::write(d.join("a.py"), "x = 1\n").unwrap();
    let mut a = app("");
    a.open_path(&d.join("a.py"));
    a.load_project_env();
    let s = screen(&mut a, 100, 10);
    assert!(
        s[9].contains("venv "),
        "the status line says so: {:?}",
        s[9]
    );
    assert!(
        a.child_env()
            .iter()
            .any(|(k, v)| k == "VIRTUAL_ENV" && v.ends_with(".venv")),
        "{:?}",
        a.child_env()
    );
    a.open_terminal(CommandSpec::new("sh").args(["-c", "echo venv=[$VIRTUAL_ENV]"]))
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut s = Vec::new();
    while std::time::Instant::now() < deadline {
        a.poll_terminals();
        s = screen(&mut a, 100, 10);
        if s.concat().contains(".venv]") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(s.concat().contains(".venv]"), "{s:?}");
    a.run_command("env");
    let text = a.doc.editor.buffer.text();
    assert!(
        text.contains("virtualenv:") && text.contains("VIRTUAL_ENV="),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn an_envrc_waits_for_trust_and_a_missing_tool_is_reported() {
    use crate::projenv::{EnvFile, ProjectEnv, Tools};
    let d = disk_dir("envrc");
    std::fs::write(d.join(".envrc"), "export A=1\n").unwrap();
    let mut a = app("");
    a.state_dir = Some(d.join("state"));
    // As if direnv were installed (it may not be here): the file needs trust.
    a.penv = ProjectEnv::Known {
        found: crate::projenv::found_for_test(vec![EnvFile::Envrc(d.join(".envrc"))]),
        tools: Tools::AwaitingTrust,
    };
    assert_eq!(
        a.penv.badge(),
        Some(("direnv".into(), crate::projenv::EnvState::NotLoaded))
    );
    a.answer_trust_env(&[d.join(".envrc")], false);
    assert!(matches!(
        a.penv,
        ProjectEnv::Known {
            tools: Tools::Declined,
            ..
        }
    ));
    assert!(
        toasts(&a).iter().any(|t| t.contains("not loaded (.envrc)")),
        "{:?}",
        toasts(&a)
    );
    // Trusted: the tool runs in the background; one that cannot run (not
    // installed, or a blocked .envrc) is reported, never silently ignored.
    if skink_lsp::find_in_path("direnv").is_none() {
        a.answer_trust_env(&[d.join(".envrc")], true);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while matches!(
            a.penv,
            ProjectEnv::Known {
                tools: Tools::Loading { .. },
                ..
            }
        ) && std::time::Instant::now() < deadline
        {
            a.poll_project_env();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            matches!(&a.penv, ProjectEnv::Known { tools: Tools::Failed(e), .. } if e.contains("direnv")),
            "{:?}",
            a.penv
        );
        assert!(
            toasts(&a).iter().any(|t| t.contains(":env")),
            "{:?}",
            toasts(&a)
        );
    }
    let _ = std::fs::remove_dir_all(&d);
}

fn toasts(a: &App) -> Vec<String> {
    a.toasts.iter().map(|t| t.text.clone()).collect()
}

#[test]
fn window_title_names_the_tab_and_the_project() {
    let dir = std::env::temp_dir().join(format!("skink-title-{}", std::process::id()));
    let proj = dir.join("myproj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("main.rs"), "fn main() {}\n").unwrap();
    let mut a = app("");
    a.set_tree_root(doc::canonical(&proj), true);
    assert_eq!(a.window_title(), "myproj");
    a.open_path(&proj.join("main.rs"));
    assert_eq!(a.window_title(), "main.rs — myproj");
    type_str(&mut a, "x");
    assert_eq!(a.window_title(), "● main.rs — myproj");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn further_command_line_paths_open_behind_the_first() {
    let d = disk_dir("also");
    std::fs::write(d.join("b.txt"), "1\n2\n3\n").unwrap();
    let mut a = app("first");
    a.open_also(&[
        skink_core::Location {
            path: d.join("b.txt"),
            line: Some(3),
            col: None,
        },
        skink_core::Location {
            path: d.join("new.txt"),
            line: None,
            col: None,
        },
    ]);
    assert_eq!(
        a.doc.editor.buffer.text(),
        "first",
        "the first tab stays selected"
    );
    assert_eq!(a.tabs.len(), 3);
    a.switch_to(1);
    assert_eq!(a.doc.editor.cursor.line, 2);
    a.switch_to(2);
    assert_eq!(a.doc.title(), "new.txt");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn double_click_selects_a_word_and_triple_click_the_line() {
    let mut a = app("one two three\nfour\n");
    screen(&mut a, 60, 6);
    let at = |a: &mut App, kind, col| {
        a.handle_mouse(MouseEvent {
            kind,
            column: col,
            row: 1,
            modifiers: KeyModifiers::NONE,
        });
    };
    let down = MouseEventKind::Down(MouseButton::Left);
    // Text starts after the gutter: column 8 is inside "two".
    for want in [None, Some("two"), Some("one two three\n"), None] {
        at(&mut a, down, 8);
        assert_eq!(a.doc.editor.selected_text().as_deref(), want);
    }
    // A second press somewhere else starts over; dragging after a double
    // click selects whole words.
    at(&mut a, down, 4);
    at(&mut a, down, 4);
    at(&mut a, MouseEventKind::Drag(MouseButton::Left), 13);
    assert_eq!(
        a.doc.editor.selected_text().as_deref(),
        Some("one two three")
    );
}

#[test]
fn auto_save_writes_files_but_asks_nothing() {
    use skink_config::AutoSave;
    let d = disk_dir("autosave");
    let f = d.join("a.txt");
    let text = || std::fs::read_to_string(&f).unwrap();
    std::fs::write(&f, "one\n").unwrap();
    let mut a = app("");
    a.open_path(&f);
    type_str(&mut a, "A");
    a.autosave_on_leave(None);
    assert_eq!(text(), "one\n", "off by default");

    a.settings.autosave = AutoSave::OnFocusChange;
    a.handle_event(Event::FocusLost);
    assert_eq!(text(), "Aone\n", "the window lost focus");
    type_str(&mut a, "B");
    a.new_scratch_tab();
    assert_eq!(text(), "ABone\n", "another tab was selected");
    a.switch_to(0);

    a.settings.autosave = AutoSave::AfterDelay;
    type_str(&mut a, "C");
    a.autosave_tick();
    assert_eq!(text(), "ABone\n", "not before the delay");
    std::thread::sleep(a.autosave_timeout().unwrap());
    a.autosave_tick();
    assert_eq!(text(), "ABCone\n");
    assert_eq!(a.autosave_timeout(), None, "nothing left to wait for");

    // Changed on disk meanwhile: never overwritten.
    type_str(&mut a, "D");
    touch_later(&f, "theirs\n");
    a.autosave_tick();
    std::thread::sleep(a.autosave_timeout().unwrap());
    a.autosave_tick();
    assert_eq!(text(), "theirs\n");
    assert_eq!(a.autosave_timeout(), None, "and not retried in a loop");
    std::fs::remove_dir_all(&d).unwrap();
}

/// Files a.txt, b.txt, ... each open in a tab.
fn app_with_files(dir: &Path, n: usize) -> App {
    let mut a = app("");
    for name in ["a.txt", "b.txt", "c.txt", "d.txt"].iter().take(n) {
        let p = dir.join(name);
        std::fs::write(&p, "text\n").unwrap();
        a.open_path(&p);
    }
    a
}

fn tab_names(a: &App) -> Vec<String> {
    (0..a.tabs.len())
        .map(|i| a.doc_at(i).map_or_else(|| "term".into(), Doc::title))
        .collect()
}

#[test]
fn several_tabs_close_at_once_and_come_back() {
    let d = disk_dir("tabs");
    let mut a = app_with_files(&d, 4);
    a.switch_to(1);
    a.run_chain("CloseRight");
    assert_eq!(tab_names(&a), ["a.txt", "b.txt"]);
    a.run_chain("ReopenClosedTab");
    assert_eq!(
        tab_names(&a),
        ["a.txt", "b.txt", "c.txt"],
        "the last one closed"
    );
    type_str(&mut a, "x");
    a.switch_to(0);
    a.run_chain("CloseOthers");
    assert_eq!(tab_names(&a), ["a.txt", "c.txt"], "unsaved tabs stay");

    // Pinned tabs move left and survive.
    a.switch_to(1);
    a.run_chain("PinTab");
    assert_eq!(tab_names(&a), ["c.txt", "a.txt"]);
    assert_eq!(a.doc.title(), "c.txt", "the same tab is still selected");
    a.run_chain("ReopenClosedTab");
    assert_eq!(
        tab_names(&a)[0],
        "c.txt",
        "reopened tabs stay right of pinned ones"
    );
    a.run_chain("CloseOthers");
    assert_eq!(tab_names(&a), ["c.txt", "b.txt"], "pinned tabs stay");
    a.switch_to(0);
    a.run_chain("CloseOthers");
    assert_eq!(tab_names(&a), ["c.txt"]);
    a.run_chain("PinTab");
    assert_eq!(a.doc.pin, crate::tabs::Pin::Unpinned);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn right_click_opens_a_menu_for_what_was_clicked() {
    let d = disk_dir("context");
    let mut a = app_with_files(&d, 3);
    a.set_tree_root(d.clone(), true);
    a.set_sidebar_view(SidebarView::Shown);
    screen(&mut a, 90, 24);
    let press = |a: &mut App, button, column, row| {
        a.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(button),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
    };
    let main = a.areas.main;
    let tab_x = a.tab_hits[0].x0 + 2;
    let crumb = |a: &App, spot| {
        let menu = crate::tabs::Crumb::Menu(spot);
        a.crumb_hits.iter().find(|h| h.2 == menu).unwrap().0
    };
    let status = a.areas.status.y;
    let format_x = crumb(&a, crate::context::Spot::Format);
    let server_x = a.areas.status.right() - 2;
    for (name, col, row, entry) in [
        ("gutter", main.x, main.y, "Log message here"),
        ("format", format_x, status, "Use CRLF line endings"),
        ("server", server_x, status, "Restart language server"),
        ("text", main.x + 6, main.y, "Refactor this"),
        ("tree", 3, a.areas.tree.y + 3, "Rename\u{2026}"),
        ("tab", tab_x, 0, "Close others"),
    ] {
        press(&mut a, MouseButton::Right, col, row);
        let s = screen(&mut a, 90, 24);
        assert!(s.iter().any(|l| l.contains(entry)), "{name}: {s:#?}");
        // A press elsewhere closes it.
        press(&mut a, MouseButton::Left, 89, 23);
        assert!(matches!(a.overlay, Overlay::None), "{name}");
    }
    assert_eq!(a.doc.title(), "a.txt", "the clicked tab was selected");
    // Entries that do not apply are left out.
    let entries = |a: &mut App, spot| -> Vec<&str> {
        a.open_context(spot, ratatui::layout::Position::ORIGIN);
        let Overlay::Context(c) = &a.overlay else {
            unreachable!()
        };
        c.labels()
    };
    use crate::context::Spot;
    a.doc.editor.set_text("see https://x.y\n");
    let plain = entries(&mut a, Spot::Text);
    assert_eq!(plain[0], "Cut", "{plain:?}");
    assert!(!plain.contains(&"Sort lines"));
    // No language server has the file: none of its entries.
    for lsp in [
        "Go to definition",
        "Rename symbol",
        "Format",
        "Code actions",
    ] {
        assert!(!plain.contains(&lsp), "{lsp}: {plain:?}");
    }
    assert!(!entries(&mut a, Spot::Gutter).contains(&"Stage change"));
    a.doc.editor.goto(Some(1), Some(7));
    assert_eq!(entries(&mut a, Spot::Text)[..2], ["Open link", "Copy link"]);
    a.run_chain("SelectAll");
    assert!(entries(&mut a, Spot::Text).contains(&"Sort lines"));
    assert!(entries(&mut a, Spot::Refactor).contains(&"Extract variable"));
    a.run_chain("Undo");
    a.run_chain("TreeSearch");
    assert!(
        matches!(&a.overlay, Overlay::Prompt(p)
            if matches!(&p.kind, crate::prompt::PromptKind::ProjectSearch { roots } if *roots == [doc::canonical(&d)])),
        "the tree's folder is the scope"
    );
    a.set_overlay(Overlay::None);
    a.run_chain("CopyRelativePath");
    assert!(a.doc.editor.message.as_deref().unwrap().ends_with("a.txt"));
    a.run_command("set indent=2");
    assert_eq!(a.doc.editor.tab_width, 2);
    // Clicking an entry runs it.
    press(&mut a, MouseButton::Right, tab_x, 0);
    let s = screen(&mut a, 90, 24);
    let row = s.iter().position(|l| l.contains("Close others")).unwrap();
    press(&mut a, MouseButton::Left, tab_x + 3, row as u16);
    assert_eq!(tab_names(&a), ["a.txt"]);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn clicking_the_path_lists_the_files_beside_it() {
    let d = disk_dir("crumbs");
    let mut a = app_with_files(&d, 2);
    screen(&mut a, 90, 10);
    let (x0, ..) = *a
        .crumb_hits
        .iter()
        .find(|h| h.2 == crate::tabs::Crumb::File)
        .unwrap();
    a.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: x0,
        row: a.areas.status.y,
        modifiers: KeyModifiers::NONE,
    });
    press(&mut a, KeyCode::Char('a'), KeyModifiers::NONE);
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.doc.title(), "a.txt");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn the_start_screen_opens_recent_files_and_projects() {
    let d = disk_dir("startscreen");
    std::fs::create_dir_all(d.join("proj/src")).unwrap();
    std::fs::write(d.join("proj/Cargo.toml"), "").unwrap();
    let file = d.join("proj/src/recent_one.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();
    let start = || {
        let mut a = app("");
        a.recent = vec![file.clone()];
        a
    };
    let mut a = start();
    let s = screen(&mut a, 100, 30).join("\n");
    for want in ["Recent projects", "proj", "Recent files", "recent_one.rs"] {
        assert!(s.contains(want), "{want}: {s}");
    }
    // Up wraps to the last row: the recent file.
    press(&mut a, KeyCode::Up, KeyModifiers::NONE);
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.doc.editor.buffer.text(), "fn main() {}\n");
    // A click opens it too; the row above is the project.
    let mut a = start();
    let s = screen(&mut a, 100, 30);
    let at = |text: &str| {
        let y = s.iter().position(|l| l.contains(text)).unwrap();
        let x = s[y].find(text).unwrap();
        (x as u16, y as u16)
    };
    let (_, y) = at("Recent projects");
    let (x, _) = at("recent_one.rs");
    assert!(a.start_click(x, y + 1));
    assert_eq!(a.focus(), Focus::Tree);
    // Enter with nothing selected, or typing, is plain editing.
    let mut a = start();
    press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.doc.editor.buffer.text(), "\n");
    assert!(!screen(&mut a, 100, 30).join("\n").contains("Recent files"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_hint_bar_follows_the_focus_and_can_be_hidden() {
    let d = disk_dir("hintbar");
    let mut a = app("some text");
    let last = |a: &mut App| screen(a, 120, 24).pop().unwrap();
    assert!(last(&mut a).contains("find file"));
    press(&mut a, KeyCode::Right, KeyModifiers::SHIFT);
    assert!(last(&mut a).contains("copy"));
    a.set_tree_root(d.clone(), true);
    assert!(last(&mut a).contains("rename"));
    press(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    a.settings.hints = false;
    assert!(
        last(&mut a).contains("EDIT"),
        "the status line is last again"
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn hover_and_answers_show_rendered_markdown() {
    let md = "Adds **two** numbers.\n\n```rust\nfn add() {}\n```\n";
    let mut a = app("text");
    a.intel.popup = crate::intel::Popup::Info(crate::intel::Info {
        kind: crate::intel::InfoKind::Hover,
        lines: Vec::new(),
        docs: md.into(),
    });
    let check = |a: &mut App| {
        let mut t = Terminal::new(TestBackend::new(90, 24)).unwrap();
        t.draw(|f| a.render(f)).unwrap();
        let buf = t.backend().buffer().clone();
        let rows: Vec<String> = (0..24)
            .map(|y| (0..90).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        assert!(
            !rows.iter().any(|r| r.contains("**") || r.contains("```")),
            "{rows:#?}"
        );
        // The fence is coloured: its keyword differs from its name.
        let y = rows.iter().position(|r| r.contains("fn add()")).unwrap();
        let x = (0..90)
            .find(|&x| buf[(x, y as u16)].symbol() == "f")
            .unwrap();
        assert_ne!(buf[(x, y as u16)].fg, buf[(x + 3, y as u16)].fg);
    };
    check(&mut a);
    // An answer tab follows the text as it streams in.
    let mut a = app("text");
    a.open_markdown_view("AI: x", "_Waiting_", crate::preview::Follow::Keep);
    let _ = screen(&mut a, 90, 24);
    a.update_view("AI: x", md, false);
    check(&mut a);
}

#[test]
fn problems_get_a_curly_underline_under_their_text() {
    let d = disk_dir("curly");
    let f = d.join("a.txt");
    std::fs::write(&f, "good bad good\n").unwrap();
    let mut a = app("");
    a.open_path(&f);
    let path = a.doc.canon.clone().unwrap();
    let at = |col| skink_lsp::Position { line: 0, col };
    let problem = skink_lsp::Diagnostic {
        range: skink_lsp::Range {
            start: at(5),
            end: at(8),
        },
        severity: skink_lsp::Severity::Error,
        message: "bad word".into(),
        source: None,
        code: None,
        tags: Vec::new(),
    };
    a.task_problems = crate::tasks::TaskProblems::Found {
        by_path: [(path, vec![problem])].into(),
        label: "t".into(),
    };
    let mut t = Terminal::new(TestBackend::new(60, 20)).unwrap();
    t.draw(|f| a.render(f)).unwrap();
    let buf = t.backend().buffer();
    let row = a.areas.main.y;
    let marked: String = (0..60)
        .filter(|&x| buf[(x, row)].modifier.contains(crate::screen::CURLY))
        .map(|x| buf[(x, row)].symbol())
        .collect();
    assert_eq!(marked, "bad");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn editorconfig_sets_indent_and_tidies_on_save() {
    let dir = disk_dir("editorconfig");
    let ec = dir.join(".editorconfig");
    let rules = "root = true\n[*]\nindent_style = space\nindent_size = 2\nend_of_line = crlf\n\
                 trim_trailing_whitespace = true\ninsert_final_newline = true\n";
    std::fs::write(&ec, rules).unwrap();
    let file = dir.join("a.txt");
    std::fs::write(&file, "\ta  \nb").unwrap();
    let mut a = app("");
    a.open_path(&file);
    assert_eq!(a.doc.editor.indent, skink_core::Indent::Spaces);
    assert_eq!(a.doc.editor.tab_width, 2);
    assert!(!a.doc.editor.buffer.is_dirty(), "opening changes nothing");
    a.doc.editor.insert_text("x");
    assert!(a.save_live(false));
    assert_eq!(std::fs::read(&file).unwrap(), b"x\ta\r\nb\r\n");
    // Edited rules reach the files that are open.
    a.open_path(&ec);
    a.doc
        .editor
        .set_text(&rules.replace("indent_size = 2", "indent_size = 8"));
    assert!(a.save_live(false));
    a.open_path(&file);
    assert_eq!(a.doc.editor.tab_width, 8);
    // Off: the settings decide.
    let mut off = a.settings.clone();
    off.editorconfig = false;
    a.apply_settings(off);
    assert_eq!(a.doc.editor.tab_width, 4);
    assert_eq!(a.doc.editor.save_rules, skink_core::SaveRules::default());
    std::fs::remove_dir_all(&dir).unwrap();
}

fn draw(a: &mut App, w: u16, h: u16) -> ratatui::buffer::Buffer {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| a.render(f)).unwrap();
    t.backend().buffer().clone()
}

/// The cell of the first `text` on screen.
fn cell_of(b: &ratatui::buffer::Buffer, text: &str) -> ratatui::buffer::Cell {
    for y in 0..b.area.height {
        let row: Vec<&str> = (0..b.area.width).map(|x| b[(x, y)].symbol()).collect();
        for x in 0..row.len() {
            if row[x..].concat().starts_with(text) {
                return b[(x as u16, y)].clone();
            }
        }
    }
    panic!("{text} is not on screen");
}

/// Wait for the cursor to count as resting, and for the answers.
fn rest(a: &mut App) {
    a.poll_background();
    std::thread::sleep(std::time::Duration::from_millis(170));
    a.on_timeout();
    settle(a);
}

#[test]
fn uses_of_the_symbol_and_server_colours_are_drawn() {
    use ratatui::style::Modifier;
    let (mut a, d) = intel_app("marks", "ab cd\nef gh\nij\n");
    a.theme = crate::theme::Theme::tokyo_night(true);
    rest(&mut a);
    let t = a.theme;
    let b = draw(&mut a, 60, 10);
    let read = t.c(t.occurrence_bg(skink_lsp::Access::Read));
    let write = t.c(t.occurrence_bg(skink_lsp::Access::Write));
    assert_eq!(cell_of(&b, "ab").bg, read);
    let ef = cell_of(&b, "ef");
    assert_eq!(ef.bg, write);
    assert!(ef.modifier.contains(Modifier::UNDERLINED));
    // The token: a macro's colour, struck through.
    assert_eq!(Some(ef.fg), t.hl_style(skink_syntax::Hl::Macro).fg);
    assert!(ef.modifier.contains(Modifier::CROSSED_OUT | Modifier::BOLD));
    assert!(!cell_of(&b, "gh").modifier.contains(Modifier::CROSSED_OUT));
    // Typing above: the token's style stays on its word at once.
    a.doc.editor.insert_text("new\n");
    let b = draw(&mut a, 60, 10);
    assert!(cell_of(&b, "ef").modifier.contains(Modifier::CROSSED_OUT));
    // Off means off.
    let mut s = a.settings.clone();
    s.occurrences = false;
    s.semantic_tokens = false;
    a.apply_settings(s);
    rest(&mut a);
    let b = draw(&mut a, 60, 10);
    assert!(!cell_of(&b, "ef").modifier.contains(Modifier::CROSSED_OUT));
    assert_eq!(a.occurrences, crate::marks::Occurrences::Off);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn without_a_server_the_same_word_is_marked() {
    let d = disk_dir("wordmarks");
    let f = d.join("a.rs");
    std::fs::write(&f, "let qq = 1;\nlet zz = qq; // qq\nlet only = 2;\n").unwrap();
    let mut a = app("");
    a.theme = crate::theme::Theme::tokyo_night(true);
    a.open_path(&f);
    let mark = a.theme.c(a.theme.occurrence_bg(skink_lsp::Access::Read));
    // (line, column, marked text or nothing)
    for (line, col, want) in [(1, 6, 2), (3, 6, 0), (1, 2, 0), (1, 4, 0)] {
        a.doc.editor.goto(Some(line), Some(col));
        screen(&mut a, 60, 10);
        rest(&mut a);
        let b = draw(&mut a, 60, 10);
        let cells = b.content.iter().filter(|c| c.bg == mark).count();
        assert_eq!(cells, want * 2, "{line}:{col}");
    }
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn unused_code_fades_and_deprecated_code_is_struck() {
    use ratatui::style::Modifier;
    use skink_lsp::{DiagnosticTag, Severity};
    let d = disk_dir("difftags");
    let f = d.join("a.txt");
    std::fs::write(&f, "unused oldapi\n").unwrap();
    let mut a = app("");
    a.theme = crate::theme::Theme::tokyo_night(true);
    a.open_path(&f);
    let problem = |s, e, tag| skink_lsp::Diagnostic {
        range: skink_lsp::Range {
            start: skink_lsp::Position { line: 0, col: s },
            end: skink_lsp::Position { line: 0, col: e },
        },
        severity: Severity::Hint,
        message: "m".into(),
        source: None,
        code: None,
        tags: vec![tag],
    };
    a.task_problems = crate::tasks::TaskProblems::Found {
        by_path: [(
            a.doc.canon.clone().unwrap(),
            vec![
                problem(0, 6, DiagnosticTag::Unnecessary),
                problem(7, 13, DiagnosticTag::Deprecated),
            ],
        )]
        .into(),
        label: "t".into(),
    };
    let b = draw(&mut a, 60, 8);
    let unused = cell_of(&b, "unused");
    assert_eq!(unused.fg, a.theme.c(a.theme.comment));
    assert!(!unused.modifier.contains(crate::screen::CURLY));
    assert!(
        cell_of(&b, "oldapi")
            .modifier
            .contains(Modifier::CROSSED_OUT)
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn colour_swatches_do_not_move_the_cursor_or_clicks() {
    let d = disk_dir("swatch");
    let f = d.join("a.css");
    std::fs::write(&f, "a { color: #ff0000; b: #00ff00 }\n").unwrap();
    let mut a = app("");
    a.theme = crate::theme::Theme::tokyo_night(true);
    a.open_path(&f);
    let b = draw(&mut a, 70, 8);
    let shown = screen(&mut a, 70, 8).join("\n");
    assert!(
        shown.contains("color: \u{25a0} #ff0000; b: \u{25a0} #00ff00"),
        "{shown}"
    );
    assert_eq!(
        cell_of(&b, "\u{25a0}").fg,
        ratatui::style::Color::Rgb(255, 0, 0)
    );
    // Where each column is drawn, a click finds that column again.
    let main = a.areas.main;
    let mut t = Terminal::new(TestBackend::new(70, 8)).unwrap();
    for col in 0..=32 {
        a.doc.editor.goto(Some(1), Some(col + 1));
        t.draw(|f| a.render(f)).unwrap();
        let at = t.get_cursor_position().unwrap();
        let x = (at.x - main.x) as usize - a.gutter_width();
        let row = a.vrow_at_row(0, main.height as usize).unwrap();
        assert_eq!(a.col_at(&row, x), col, "cell {x}");
        let text = a.doc.editor.buffer.line_text(0);
        if let Some(c) = text.chars().nth(col) {
            assert_eq!(t.backend().buffer()[(at.x, at.y)].symbol(), c.to_string());
        }
    }
    // Soft-wrapped: a row that is full keeps its text instead.
    a.set_soft_wrap(true);
    let shown = screen(&mut a, 20, 10).join("\n");
    assert!(shown.contains("#00ff00"), "{shown}");
    let mut off = a.settings.clone();
    off.color_swatches = false;
    a.apply_settings(off);
    assert!(!screen(&mut a, 70, 8).join("\n").contains('\u{25a0}'));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn csv_previews_as_a_table_with_its_header_kept() {
    let d = disk_dir("csvprev");
    let f = d.join("a.csv");
    let rows: String = (0..60).map(|i| format!("item{i},{i}\n")).collect();
    std::fs::write(&f, format!("name,count\n{rows}")).unwrap();
    let mut a = app("");
    a.open_path(&f);
    a.toggle_preview();
    let s = screen(&mut a, 60, 20);
    let at = |s: &[String], t: &str| s.iter().position(|l| l.contains(t));
    assert!(at(&s, "name   \u{2502} count").is_some(), "{s:?}");
    assert!(at(&s, "item0  \u{2502}     0").is_some(), "{s:?}");
    // Every step down and up keeps the cursor's row and the names in view.
    for (key, n) in [(KeyCode::Down, 50), (KeyCode::Up, 40)] {
        for _ in 0..n {
            press(&mut a, key, KeyModifiers::NONE);
            let s = screen(&mut a, 60, 20);
            let here = a.doc.editor.buffer.line_text(a.doc.editor.cursor.line);
            assert!(at(&s, here.trim()).is_some(), "{here}: {s:?}");
            assert!(at(&s, "name   \u{2502} count").is_some(), "{here}: {s:?}");
        }
    }
    // A preview opened from the middle of the file has the names too.
    a.close_tab(a.active);
    a.open_path(&f);
    a.doc.editor.goto(Some(40), Some(1));
    a.toggle_preview();
    let s = screen(&mut a, 60, 20);
    assert!(
        at(&s, "item38").is_some() && at(&s, "name   \u{2502} count").is_some(),
        "{s:?}"
    );
    // Follows edits of the source.
    a.toggle_preview();
    a.doc.editor.goto(Some(2), Some(1));
    a.doc.editor.insert_text("new,5\n");
    a.toggle_preview();
    assert!(a.rendered_preview().is_some());
    a.doc.editor.goto(Some(1), Some(1));
    let s = screen(&mut a, 60, 20);
    assert!(
        a.doc.editor.buffer.text().contains("new    \u{2502}     5"),
        "{s:?}"
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn json_previews_as_a_tree_for_keys_and_clicks() {
    let d = disk_dir("jsonprev");
    let f = d.join("a.json");
    std::fs::write(&f, "{\"list\": [1, 2], \"z\": true}").unwrap();
    let mut a = app("");
    a.open_path(&f);
    a.toggle_preview();
    let lines = |a: &mut App| {
        screen(a, 60, 20);
        a.doc.editor.buffer.len_lines()
    };
    assert_eq!(lines(&mut a), 5);
    press(&mut a, KeyCode::Down, KeyModifiers::NONE);
    for (key, want) in [
        (KeyCode::Enter, 3),
        (KeyCode::Right, 5),
        (KeyCode::Left, 3),
        (KeyCode::Char(' '), 5),
        (KeyCode::Char('-'), 3),
        (KeyCode::Char('+'), 5),
    ] {
        press(&mut a, key, KeyModifiers::NONE);
        assert_eq!(lines(&mut a), want, "{key:?}");
    }
    let main = a.areas.main;
    let s = screen(&mut a, 60, 20);
    let y = s.iter().position(|l| l.contains("list")).unwrap() as u16;
    let click = |a: &mut App, x| {
        a.handle_event(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        }));
    };
    click(&mut a, main.x + 4);
    assert_eq!(lines(&mut a), 3, "a click on the arrow");
    click(&mut a, main.x + 40);
    assert_eq!(lines(&mut a), 3, "a click elsewhere only moves the cursor");
    std::fs::remove_dir_all(&d).unwrap();
}

/// Wait until a suggestion shows (or nothing more can come).
fn await_ghost(a: &mut App) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while a.ghost_text().is_none() && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(10));
        a.poll_background();
        a.on_timeout();
    }
}

#[test]
fn ghost_text_is_taken_whole_by_word_by_typing_or_dropped() {
    use KeyCode::{Char, Esc, Right, Tab};
    const NONE: KeyModifiers = KeyModifiers::NONE;
    const ALT: KeyModifiers = KeyModifiers::ALT;
    // (keys once "two three" shows, the line, what still shows)
    type Case = (
        &'static [(KeyCode, KeyModifiers)],
        &'static str,
        Option<&'static str>,
    );
    let cases: &[Case] = &[
        (&[(Tab, NONE)], "1 two three;", None),
        (&[(Right, ALT)], "1 two;", Some(" three")),
        (&[(Right, ALT), (Right, ALT)], "1 two three;", None),
        (
            &[(Char('t'), NONE), (Char('w'), NONE)],
            "1 tw;",
            Some("o three"),
        ),
        (&[(Char('t'), NONE), (Tab, NONE)], "1 two three;", None),
        (&[(Char('x'), NONE)], "1 x;", None),
        (&[(Esc, NONE)], "1 ;", None),
        (&[(Esc, NONE), (Tab, NONE)], "1 \t;", None),
        (&[(KeyCode::Left, NONE)], "1 ;", None),
    ];
    for (keys, line, left) in cases {
        let (mut a, d) = intel_app(
            "ghost", "1;
",
        );
        a.settings.ghost_text = "lsp".into();
        a.settings.autocomplete = false;
        a.poll_background();
        a.doc.editor.goto(Some(1), Some(2));
        a.poll_background();
        assert_eq!(a.ghost_text(), None, "moving asks nothing");
        press(&mut a, Char(' '), NONE);
        await_ghost(&mut a);
        assert_eq!(a.ghost_text(), Some("two three"), "one line only");
        // Drawn after the cursor, before the rest of the line.
        let mut t = Terminal::new(TestBackend::new(60, 10)).unwrap();
        t.draw(|f| a.render(f)).unwrap();
        let at = t.get_cursor_position().unwrap();
        let row: String = (at.x..60)
            .map(|x| t.backend().buffer()[(x, at.y)].symbol())
            .collect();
        assert!(row.starts_with("two three;"), "{row}");
        assert_eq!(a.doc.editor.buffer.line_text(0), "1 ;", "not in the file");
        for (k, m) in *keys {
            press(&mut a, *k, *m);
            a.poll_background();
        }
        assert_eq!(a.doc.editor.buffer.line_text(0), *line, "{keys:?}");
        assert_eq!(a.ghost_text(), *left, "{keys:?}");
        std::fs::remove_dir_all(&d).unwrap();
    }
}

#[test]
fn a_local_model_suggests_and_a_missing_one_is_mentioned_once() {
    use std::io::{Read, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    let seen = std::thread::spawn(move || {
        let (mut s, _) = server.accept().unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut got = String::new();
        while !got.ends_with('}') {
            let mut part = [0; 4096];
            let n = s.read(&mut part).unwrap();
            got.push_str(&String::from_utf8_lossy(&part[..n]));
        }
        let body = r#"{"content": "llo\u001b[31m"}"#;
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        s.write_all((head + body).as_bytes()).unwrap();
        got
    });
    let mut a = app("
after");
    a.poll_background();
    a.settings.ghost_text = url;
    a.poll_background();
    type_str(&mut a, "he");
    await_ghost(&mut a);
    assert_eq!(a.ghost_text(), Some("llo"), "cut at a control character");
    let got = seen.join().unwrap();
    assert!(got.starts_with("POST /infill "), "{got}");
    assert!(got.contains(r#""input_prefix":"he""#) && got.contains(r#""input_suffix":"\nafter""#));
    // The server is gone now: said once.
    let mut said = Vec::new();
    for _ in 0..2 {
        a.doc.editor.message = None;
        type_str(&mut a, "z");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(8);
        a.poll_background();
        while !matches!(a.ghost, crate::ghost::Ghost::Nothing(_)) && std::time::Instant::now() < end
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
            a.poll_background();
            a.on_timeout();
        }
        said.push(a.doc.editor.message.is_some());
    }
    assert_eq!(said, [true, false]);
    // Off asks nothing.
    a.settings.ghost_text = "off".into();
    type_str(&mut a, "q");
    a.poll_background();
    assert_eq!(a.ghost_timeout(), None);
}
