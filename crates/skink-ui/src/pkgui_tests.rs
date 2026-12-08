use super::*;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use skink_core::Buffer;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("skink-pkgui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Installed grammars live in skink-syntax's process-wide registry, and
/// these tests install the same one: one at a time, each starting without
/// it, or a test finds the grammar another one registered (Windows CI).
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    skink_syntax::unregister_grammar("skinktest");
    guard
}

fn app(root: &Path) -> App {
    let mut a = App::new(
        Editor::new(Buffer::empty()),
        Keymap::defaults(),
        Backend::Local,
    );
    a.data_dir = Some(root.join("data"));
    a.state_dir = None;
    a.config_dir = None;
    a
}

fn cmd(a: &mut App, line: &str) {
    a.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
    for c in line.chars() {
        a.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    a.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
}

/// Poll until the background package work is done (20 s at most).
fn settle(a: &mut App) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !a.pkgs.work.is_empty() {
        assert!(Instant::now() < deadline, "package work did not finish");
        a.poll_packages();
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn toasts(a: &App) -> Vec<String> {
    a.toasts.iter().map(|t| t.text.clone()).collect()
}

/// A package with the skink-syntax test grammar (an original grammar).
fn package(dir: &Path) {
    let wasm = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../skink-syntax/tests/fixtures/skinktest/skinktest.wasm");
    std::fs::create_dir_all(dir.join("grammars")).unwrap();
    std::fs::copy(wasm, dir.join("grammars/skinkui.wasm")).unwrap();
    std::fs::write(dir.join("hl.scm"), "\"let\" @keyword\n(number) @number\n").unwrap();
    std::fs::write(
        dir.join("skink-package.toml"),
        r#"[package]
name = "skinkui"
version = "0.1.0"

[[grammar]]
# The test grammar's C name is skinktest; the file can be called anything.
name = "skinktest"
wasm = "grammars/skinkui.wasm"
highlights = "hl.scm"
extensions = ["skui"]
"#,
    )
    .unwrap();
}

#[test]
fn an_installed_package_colours_files_at_once_and_disabling_it_stops() {
    let _serial = serial();
    let root = temp("install");
    package(&root.join("pkg"));
    std::fs::write(root.join("a.skui"), "let x = 42\n").unwrap();
    let mut a = app(&root);
    a.open_path(&root.join("a.skui"));
    assert!(a.doc.syntax.is_none(), "no grammar before the install");

    cmd(&mut a, &format!("install {}", root.join("pkg").display()));
    settle(&mut a);
    assert!(
        toasts(&a)
            .iter()
            .any(|t| t == "installed skinkui 0.1.0: colours for .skui"),
        "{:?}",
        toasts(&a)
    );
    // The open file picked the grammar up without reopening.
    let syn = a.doc.syntax.as_ref().expect("coloured after the install");
    assert_eq!(syn.hl.lang().name(), "skinktest");

    cmd(&mut a, "packages list");
    assert!(a.doc.editor.buffer.text().contains("skinkui"));
    assert!(a.doc.editor.buffer.text().contains(" on "));

    cmd(&mut a, "packages disable skinkui");
    a.open_path(&root.join("a.skui"));
    assert!(a.doc.syntax.is_none(), "disabled: no colours");
    cmd(&mut a, "packages enable skinkui");
    assert!(a.doc.syntax.is_some());

    cmd(&mut a, "uninstall skinkui");
    assert!(a.doc.syntax.is_none());
    assert!(!root.join("data/packages/skinkui").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_file_without_a_grammar_suggests_its_package_once() {
    let _serial = serial();
    let root = temp("hint");
    for f in ["a.kt", "b.kt", "c.unknownext"] {
        std::fs::write(root.join(f), "").unwrap();
    }
    let mut a = app(&root);
    a.open_path(&root.join("a.kt"));
    a.open_path(&root.join("b.kt"));
    a.open_path(&root.join("c.unknownext"));
    let hints: Vec<String> = toasts(&a)
        .into_iter()
        .filter(|t| t.starts_with("No grammar"))
        .collect();
    assert_eq!(hints, ["No grammar for .kt"]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn install_dot_asks_before_installing_what_the_project_needs() {
    let _serial = serial();
    let root = temp("dot");
    let p = root.join("proj");
    std::fs::create_dir_all(p.join("src")).unwrap();
    std::fs::write(p.join("src/Main.kt"), "").unwrap();
    std::fs::write(p.join("Cargo.toml"), "").unwrap();
    let mut a = app(&root);
    a.open_path(&p.join("Cargo.toml"));
    a.set_tree_root(p.clone(), false);
    cmd(&mut a, "install .");
    settle(&mut a);
    let Overlay::Prompt(pr) = &a.overlay else {
        panic!("expected the plan question, toasts: {:?}", toasts(&a));
    };
    assert!(
        pr.label.starts_with("Install kotlin (1 file (.kt))?"),
        "{}",
        pr.label
    );
    // No: nothing is installed.
    a.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
    assert!(a.pkgs.work.is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_package_script_asks_once_per_version() {
    let _serial = serial();
    let root = temp("script");
    let pkg = root.join("pkg");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(pkg.join("init.lua"), "-- v1\n").unwrap();
    std::fs::write(
        pkg.join("skink-package.toml"),
        "[package]\nname = \"luapkg\"\nversion = \"1.0.0\"\n\n[[script]]\npath = \"init.lua\"\n",
    )
    .unwrap();
    let store = packages::Store::at(root.join("data"));
    assert!(matches!(
        store.install(
            &packages::Spec::Dir(pkg.clone()),
            packages::When::Always,
            &mut |_| {}
        ),
        packages::Job::Done(_)
    ));
    let asked = |a: &App| match &a.overlay {
        Overlay::Prompt(p) => Some(p.label.clone()),
        _ => None,
    };
    let start = |root: &Path| {
        let mut a = app(root);
        a.state_dir = Some(root.join("state"));
        a.load_packages();
        a.load_scripts(None);
        a
    };
    let mut a = start(&root);
    let label = asked(&a).expect("asks before running a package script");
    assert!(
        label.starts_with("The package luapkg has a script (init.lua)"),
        "{label}"
    );
    a.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
    assert!(a.scripts_loaded());
    // Trusted: the next start runs it without asking.
    assert_eq!(asked(&start(&root)), None);
    // A new version changes the script: asked again.
    std::fs::write(pkg.join("init.lua"), "-- v2\n").unwrap();
    store.install(
        &packages::Spec::Dir(pkg),
        packages::When::Always,
        &mut |_| {},
    );
    assert!(asked(&start(&root)).is_some());
    let _ = std::fs::remove_dir_all(&root);
}

fn key(a: &mut App, code: KeyCode, mods: KeyModifiers) {
    a.handle_key(KeyEvent::new(code, mods));
}

#[test]
fn the_catalog_lists_installs_and_removes() {
    let _serial = serial();
    let root = temp("catalog");
    package(&root.join("pkg"));
    let mut a = app(&root);
    cmd(&mut a, &format!("install {}", root.join("pkg").display()));
    settle(&mut a);
    a.toasts.clear();
    cmd(&mut a, "packages");
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
    let mut screen = |a: &mut App| {
        t.draw(|f| a.render(f)).unwrap();
        t.backend().to_string()
    };
    let s = screen(&mut a);
    for want in ["Installed", "skinkui", "0.1.0", "Available"] {
        assert!(s.contains(want), "{want}: {s}");
    }
    // Searching finds a package by name; Esc clears, then closes.
    for c in "kotl".chars() {
        key(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    let s = screen(&mut a);
    assert!(s.contains("kotlin") && !s.contains("skinkui"), "{s}");
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    // The installed one is first: off, on, removed.
    key(&mut a, KeyCode::Home, KeyModifiers::NONE);
    for want in [packages::PkgState::Disabled, packages::PkgState::Installed] {
        key(&mut a, KeyCode::Char('d'), KeyModifiers::CONTROL);
        assert_eq!(a.pkgs.installed[0].state, want);
    }
    key(&mut a, KeyCode::Delete, KeyModifiers::NONE);
    assert!(a.pkgs.installed.is_empty());
    a.toasts.clear();
    assert!(!screen(&mut a).contains("skinkui"));
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::None));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_new_project_offers_its_packages_once_and_alt_enter_takes_the_offer() {
    let _serial = serial();
    let root = temp("offer");
    let p = root.join("proj");
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("Main.kt"), "").unwrap();
    std::fs::write(p.join("Cargo.toml"), "").unwrap();
    let open = || {
        let mut a = app(&root);
        a.state_dir = Some(root.join("state"));
        a.open_path(&p.join("Cargo.toml"));
        a.offer_project_kits();
        settle(&mut a);
        a
    };
    let mut a = open();
    assert_eq!(toasts(&a), ["Packages for this project: kotlin"]);
    assert_eq!(toasts(&open()), [""; 0], "only the first time");

    // A package that installs without a network.
    package(&root.join("pkg"));
    a.toasts.clear();
    a.toast_offer(
        "offer",
        crate::nav::ToastAction::Install(vec![packages::Spec::Dir(root.join("pkg"))]),
    );
    key(&mut a, KeyCode::Enter, KeyModifiers::ALT);
    settle(&mut a);
    assert_eq!(a.pkgs.installed.len(), 1);
    let _ = std::fs::remove_dir_all(&root);
}
