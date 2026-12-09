use skink_config::Keymap;
use skink_core::{Buffer, Editor, Location, parse_location};
use skink_host::HostEndpoint;
use skink_ui::lean::{self, HandOff, LaunchMode, ModeFlag};
use skink_ui::{App, Exit, run, update};
use std::{path::Path, process::ExitCode};

const USAGE: &str = "usage: skink [--version] [--scratch|--project] [path[:line[:col]] ...]
       COMMAND | skink -                         (edit what COMMAND printed)
       skink --upgrade [--check] [--version X]   (also: skink upgrade ...)
       skink ssh [user@]host[:port][:path] | NAME   (edit on another machine)
       skink --install NAME|owner/repo[/package][@tag]|DIR|. [-y]   (packages)
       skink --doctor                            (check this terminal and machine)
       skink --setup [git|editor] [-y]           (make Skink the editor of git and other tools)
       skink --uninstall NAME | --list | --search TEXT | --update-packages
       skink code TOOL ARGS...                   (code tools for agents and scripts; skink code --help)
       skink mcp                                 (the same tools as an MCP server on stdio)
       skink --embed [path ...]                  (for a GUI: JSON lines on stdin/stdout, docs/EMBEDDING.md)
  path may be a file or a directory (several open as tabs; further
  directories join the file tree); no path inside a project restores
  its last session.
  Files git or other tools hand their editor (COMMIT_EDITMSG, rebase lists,
  temp files) open lean: one buffer, Ctrl-Q done, :cq cancels (exit 1).
  --scratch forces that mode, --project the full editor.
  skink --diff A B   compare two files side by side (n/p next change,
  < > copy a change across, Enter edits, s saves). skink --setup git
  makes it git's difftool.";

/// `skink --upgrade [--check] [--version X]`.
fn upgrade(args: &[String]) -> ExitCode {
    let mut mode = update::Mode::Install;
    let mut pin = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--upgrade" | "upgrade" => {}
            "--check" => mode = update::Mode::Check,
            "--version" => match it.next() {
                Some(v) => pin = Some(v.clone()),
                None => {
                    eprintln!("skink: --version needs a version, e.g. --version 0.1.0");
                    return ExitCode::from(2);
                }
            },
            other => {
                eprintln!("skink: unknown upgrade option {other}\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let source = update::Source::from_env(pin.as_deref());
    match update::upgrade(&source, mode) {
        Ok(o) => {
            println!("{o}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("skink: {e}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    update::cleanup_previous();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "upgrade") || args.iter().any(|a| a == "--upgrade") {
        return upgrade(&args);
    }
    if skink_ui::pkgcli::wants(&args) {
        return ExitCode::from(skink_ui::pkgcli::main(&args));
    }
    if args.first().is_some_and(|a| a == "--setup") {
        return ExitCode::from(skink_ui::setup::main(&args[1..]));
    }
    if args.first().is_some_and(|a| a == "code") {
        return ExitCode::from(skink_ui::toolbox::code_main(&args[1..]));
    }
    if args.first().is_some_and(|a| a == "mcp") {
        return ExitCode::from(skink_ui::toolbox::mcp_main(&args[1..]));
    }
    if args.first().is_some_and(|a| a == "ssh") {
        let code = skink_ui::ssh::main(&args[1..]);
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    // Hidden: the local side of `skink ssh` answering the remote editor.
    if args.first().is_some_and(|a| a == "--remote-notify") {
        let code = skink_ui::remote_notify_main(&args[1..]);
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    // Hidden: `skink ssh` checks that the remote binary really is Skink.
    if args.first().is_some_and(|a| a == "--remote-hello") {
        println!("{} {}", skink_ui::ssh::HELLO, env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let mut targets: Vec<String> = Vec::new();
    let mut exit_after_first_frame = false;
    let mut flag = ModeFlag::Auto;
    let mut remote_token = None;
    let mut compare: Option<(String, String)> = None;
    let mut embed = false;
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--diff" => match (it.next(), it.next()) {
                (Some(a), Some(b)) => compare = Some((a, b)),
                _ => {
                    eprintln!("skink: --diff needs two files: skink --diff A B");
                    return ExitCode::from(2);
                }
            },
            // Hidden: started by `skink ssh` on the remote.
            "--remote" => match it.next() {
                Some(t) => remote_token = Some(t),
                None => {
                    eprintln!("skink: --remote needs the session token");
                    return ExitCode::from(2);
                }
            },
            "--version" | "-V" => {
                println!("skink {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--doctor" => {
                print!("{}", skink_ui::doctor::report());
                return ExitCode::SUCCESS;
            }
            "--embed" => embed = true,
            "--scratch" => flag = ModeFlag::Scratch,
            "--project" => flag = ModeFlag::Project,
            // Hidden: draw one frame and exit (startup/RSS measurement).
            "--exit-after-first-frame" => exit_after_first_frame = true,
            a if a.starts_with('-') && a != "-" => {
                eprintln!("skink: unknown option {a}\n{USAGE}");
                return ExitCode::from(2);
            }
            _ => targets.push(arg),
        }
    }

    if let Some((a, b)) = compare {
        if !targets.is_empty() {
            eprintln!("skink: --diff takes exactly two files\n{USAGE}");
            return ExitCode::from(2);
        }
        return compare_files(Path::new(&a), Path::new(&b), exit_after_first_frame);
    }
    // `-`, or a pipe with no path: the piped text is the first tab. `--remote`
    // and the start-up measurement may run with anything on stdin.
    // A host program talks on stdin: never read it as text, never hand
    // off to an outer Skink, always the full editor.
    if embed {
        if compare.is_some() || remote_token.is_some() || targets.iter().any(|t| t == "-") {
            eprintln!("skink: --embed takes only paths\n{USAGE}");
            return ExitCode::from(2);
        }
        flag = ModeFlag::Project;
    }
    let dash = targets.iter().any(|t| t == "-");
    targets.retain(|t| t != "-");
    let piped = if !embed
        && (dash || (targets.is_empty() && remote_token.is_none() && !exit_after_first_frame))
    {
        match read_piped(dash) {
            Ok(text) => text,
            Err(e) => {
                eprintln!("skink: reading standard input: {e}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };
    let no_args = targets.is_empty() && piped.is_none();
    let mut locs = targets.iter().map(|a| parse_location(a, Path::exists));
    let loc = match piped {
        Some(_) => None,
        None => locs.next(),
    };
    let also: Vec<Location> = locs.collect();
    let file = loc.as_ref().filter(|l| !l.path.is_dir());
    // A file for another tool (git, Ctrl-G in Claude Code / Codex, crontab)
    // opens lean: one buffer, no project services.
    let mode = match file {
        Some(_) if !also.is_empty() && flag == ModeFlag::Auto => LaunchMode::Project,
        Some(l) => lean::detect(flag, Some(&l.path)),
        None if no_args => lean::detect(flag, None),
        None => LaunchMode::Project,
    };
    // Inside one of Skink's terminal tabs: open it there instead of nesting.
    if let Some(l) = file
        && !exit_after_first_frame
        && !embed
    {
        match lean::hand_off(&l.path, l.line, l.col, &mode) {
            HandOff::NotNested => {}
            HandOff::Finished(e) => {
                for l in also.iter().filter(|l| !l.path.is_dir()) {
                    if let HandOff::Unreachable(why) = lean::hand_off(&l.path, l.line, l.col, &mode)
                    {
                        eprintln!("skink: {}: {why}", l.path.display());
                        return ExitCode::FAILURE;
                    }
                }
                return exit_code(e);
            }
            HandOff::Unreachable(why) => {
                eprintln!("skink: the Skink window did not take the file ({why}); opening it here");
            }
        }
    }
    let lean_mode = matches!(mode, LaunchMode::Lean(_));
    let launched_file = file.is_some();
    let mut tree_root = None;
    // A big file loads after the first frame, so the window opens at once.
    let mut background = None;
    let (mut editor, goto, is_file) = match loc {
        None => {
            let mut ed = Editor::new(Buffer::empty());
            if let Some(text) = &piped {
                ed.set_text(text);
            }
            (ed, None, false)
        }
        Some(loc) => {
            if loc.path.is_dir() {
                // A directory opens the file tree beside an empty buffer.
                tree_root = Some(loc.path.clone());
                (Editor::new(Buffer::empty()), None, false)
            } else {
                let plan = skink_ui::bigfile::plan(&loc.path);
                let opened = match plan {
                    skink_ui::bigfile::Plan::Now => Buffer::open(&loc.path),
                    skink_ui::bigfile::Plan::Background { .. } => {
                        background = Some((loc.line, loc.col));
                        Ok(Buffer::loading(&loc.path))
                    }
                    skink_ui::bigfile::Plan::Disk { .. } => Buffer::open_disk(&loc.path),
                };
                match opened {
                    Ok(b) => {
                        let file = !b.is_read_only() || background.is_some();
                        (Editor::new(b), Some((loc.line, loc.col)), file)
                    }
                    // A path that does not exist yet opens as an empty buffer
                    // that remembers the name, so the first save creates it.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        (Editor::new(Buffer::new_file(&loc.path)), None, true)
                    }
                    Err(e) => {
                        eprintln!("skink: {}: {e}", loc.path.display());
                        return ExitCode::FAILURE;
                    }
                }
            }
        }
    };
    if let Some((line, col)) = goto {
        editor.goto(line, col);
    }

    let host = HostEndpoint::from_env();
    let mut app = App::new(
        editor,
        Keymap::defaults(),
        skink_host::backend(host.as_ref()),
    );
    // Language servers run locally (when installed); inside EveryAI the
    // delegated provider takes over once it is wired (see docs/HANDOVER.md).
    app.startup();
    if let Some(goto) = background {
        app.load_live_in_background(goto);
    }
    if let Some(root) = tree_root {
        app.set_tree_root(root, true);
    }
    // Lean: never the session (the user's real one stays untouched), no
    // language servers.
    if no_args && !lean_mode && !exit_after_first_frame {
        app.start_session_here();
    }
    let is_file = is_file || also.iter().any(|l| !l.path.is_dir());
    if is_file && !lean_mode && !exit_after_first_frame {
        app.request_lsp();
    }
    app.set_launch(mode);
    // Rex and other terminals that resume programs (OSC 7577): the full
    // editor tells them how to come back. Lean mode belongs to git or
    // another tool, and `skink ssh`'s remote side to the local one.
    if !lean_mode && remote_token.is_none() && !exit_after_first_frame && !embed {
        app.set_resume_token(std::env::var(skink_core::RESUME_TOKEN_VAR).ok());
    }
    // Unsaved edits a crashed or killed Skink left behind come back as
    // unsaved tabs (lean mode never touches them).
    if !exit_after_first_frame {
        app.restore_unsaved();
    }
    if launched_file && !exit_after_first_frame {
        app.launched_with_file();
    }
    app.open_also(&also);
    if let Some(t) = remote_token {
        app.set_remote(t);
    }
    let ran = match embed {
        true => skink_ui::embed::run(app),
        false => run(app, exit_after_first_frame),
    };
    match ran {
        Ok(e) => exit_code(e),
        Err(e) => {
            eprintln!("skink: {e}");
            ExitCode::FAILURE
        }
    }
}

/// All of standard input, when something is piped in (always for `-`; an
/// empty pipe without it is just "no text", e.g. stdin from /dev/null).
/// Afterwards stdin is the terminal again, where keys are read from.
fn read_piped(dash: bool) -> std::io::Result<Option<String>> {
    use std::io::{IsTerminal, Read};
    if std::io::stdin().is_terminal() {
        return match dash {
            true => Err(std::io::Error::other("nothing is piped in")),
            false => Ok(None),
        };
    }
    let mut bytes = Vec::new();
    std::io::stdin().lock().read_to_end(&mut bytes)?;
    #[cfg(unix)]
    if std::io::stdout().is_terminal() {
        rustix::stdio::dup2_stdin(std::io::stdout())?;
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Ok((dash || !text.is_empty()).then_some(text))
}

/// `skink --diff A B` (also `git difftool`): one comparison tab, no session.
fn compare_files(a: &Path, b: &Path, exit_after_first_frame: bool) -> ExitCode {
    for p in [a, b] {
        if !p.exists() {
            eprintln!("skink: {}: no such file", p.display());
            return ExitCode::from(2);
        }
    }
    let host = HostEndpoint::from_env();
    let mut app = App::new(
        Editor::new(Buffer::empty()),
        Keymap::defaults(),
        skink_host::backend(host.as_ref()),
    );
    app.startup();
    app.set_launch(LaunchMode::Project);
    if let Err(e) = app.open_compare_at_start(a, b) {
        eprintln!("skink: {e}");
        return ExitCode::from(2);
    }
    match run(app, exit_after_first_frame) {
        Ok(e) => exit_code(e),
        Err(e) => {
            eprintln!("skink: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `:cq` exits 1, so git aborts the commit or rebase.
fn exit_code(e: Exit) -> ExitCode {
    match e {
        Exit::Done => ExitCode::SUCCESS,
        Exit::Cancelled => ExitCode::from(1),
    }
}
