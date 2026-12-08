//! `skink --doctor` and `:setup`: what this terminal and machine give Skink,
//! and how to fix what is missing. Every check is one function from facts to
//! a `Check`; every fix is data (`Fix`).

use crate::packages::Spec;
use crate::picker::{Item, Picker, Target};
use crate::setup::{self, Group};
use crate::{App, Overlay, agents, hints::KeyProtocol, icons::IconSet};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Good,
    /// Works, but not as well as it could.
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fix {
    None,
    /// Lines for a config file, copied to the clipboard, and which file.
    Copy {
        file: &'static str,
        text: &'static str,
    },
    /// A shell command, run in a terminal tab.
    Run(&'static str),
    Package(&'static str),
    /// Changes to git's or the shell's settings, shown before they are made.
    Setup(Group),
}

impl std::fmt::Display for Fix {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fix::None => Ok(()),
            Fix::Copy { file, text } => write!(f, "add to {file}: {text}"),
            Fix::Run(cmd) => write!(f, "run: {cmd}"),
            Fix::Package(p) => write!(f, "install the package {p} (skink --install {p})"),
            Fix::Setup(Group::Git) => write!(f, "run: skink --setup git"),
            Fix::Setup(Group::Editor) => write!(
                f,
                "run: skink --setup editor (this terminal only: {})",
                setup::export_line()
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub state: State,
    pub detail: String,
    pub fix: Fix,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Terminal {
    Tmux,
    /// Superlogical's Rex (terminal and multiplexer on libghostty).
    Rex,
    Kitty,
    Ghostty,
    WezTerm,
    ITerm,
    Alacritty,
    Foot,
    VsCode,
    Windows,
    /// GNOME Terminal and others on VTE.
    Vte,
    Konsole,
    Apple,
    /// The Linux console, or no escape codes at all.
    Console,
    Other,
}

/// How a terminal is recognised: the first row that matches wins, so a
/// multiplexer comes before the terminal it runs in.
const TERMINALS: &[(&str, &str, Terminal)] = &[
    ("TMUX", "", Terminal::Tmux),
    // Rex panes may carry the variables of the terminal its server was
    // started from, so it comes before them.
    ("REX_BLOCK", "", Terminal::Rex),
    ("TERM", "xterm-rex", Terminal::Rex),
    ("KITTY_WINDOW_ID", "", Terminal::Kitty),
    ("GHOSTTY_RESOURCES_DIR", "", Terminal::Ghostty),
    ("WEZTERM_EXECUTABLE", "", Terminal::WezTerm),
    ("TERM_PROGRAM", "iterm.app", Terminal::ITerm),
    ("TERM_PROGRAM", "vscode", Terminal::VsCode),
    ("TERM_PROGRAM", "wezterm", Terminal::WezTerm),
    ("TERM_PROGRAM", "ghostty", Terminal::Ghostty),
    ("TERM_PROGRAM", "apple_terminal", Terminal::Apple),
    ("WT_SESSION", "", Terminal::Windows),
    ("KONSOLE_VERSION", "", Terminal::Konsole),
    ("VTE_VERSION", "", Terminal::Vte),
    ("ALACRITTY_WINDOW_ID", "", Terminal::Alacritty),
    ("TERM", "kitty", Terminal::Kitty),
    ("TERM", "ghostty", Terminal::Ghostty),
    ("TERM", "foot", Terminal::Foot),
    ("TERM", "alacritty", Terminal::Alacritty),
    ("TERM", "linux", Terminal::Console),
    ("TERM", "dumb", Terminal::Console),
];

/// The terminal Skink runs in, from its environment.
pub fn this_terminal() -> Terminal {
    terminal(&|k| std::env::var(k).ok())
}

pub fn terminal(var: &dyn Fn(&str) -> Option<String>) -> Terminal {
    TERMINALS
        .iter()
        .find(|(k, want, _)| var(k).is_some_and(|v| v.to_lowercase().contains(want)))
        .map_or(Terminal::Other, |r| r.2)
}

const TMUX: &str = "~/.tmux.conf";

fn true_color_fix(t: Terminal) -> Fix {
    match t {
        Terminal::Tmux => Fix::Copy {
            file: TMUX,
            text: "set -as terminal-features \",*:RGB\"\nset-environment -g COLORTERM truecolor",
        },
        _ => Fix::Copy {
            file: "your shell's start-up file",
            text: "export COLORTERM=truecolor",
        },
    }
}

fn keys_fix(t: Terminal) -> (&'static str, Fix) {
    match t {
        Terminal::WezTerm => (
            "off in WezTerm's settings",
            Fix::Copy {
                file: "wezterm.lua",
                text: "config.enable_kitty_keyboard = true",
            },
        ),
        Terminal::ITerm => (
            "turn on Settings > Profiles > Keys > Report modifiers using CSI u",
            Fix::None,
        ),
        Terminal::Tmux => (
            "tmux does not pass these keys on; run Skink outside tmux to get them",
            Fix::None,
        ),
        _ => (
            "this terminal does not send them (kitty, Ghostty, WezTerm, foot and Alacritty do)",
            Fix::None,
        ),
    }
}

fn font_fix(t: Terminal) -> Fix {
    match t {
        Terminal::Alacritty => Fix::Copy {
            file: "alacritty.toml",
            text: "[font]\nnormal = { family = \"JetBrainsMono Nerd Font Mono\" }",
        },
        Terminal::Foot => Fix::Copy {
            file: "foot.ini",
            text: "[main]\nfont=JetBrainsMono Nerd Font Mono:size=11",
        },
        Terminal::VsCode => Fix::Copy {
            file: "VS Code's settings.json",
            text: "\"terminal.integrated.fontFamily\": \"JetBrainsMono Nerd Font Mono\"",
        },
        Terminal::Windows => Fix::Copy {
            file: "Windows Terminal's settings.json, in profiles.defaults",
            text: "\"font\": { \"face\": \"JetBrainsMono Nerd Font Mono\" }",
        },
        _ => Fix::None,
    }
}

/// How to get a language server that is not on PATH.
const SERVERS: &[(&str, Fix)] = &[
    ("rust", Fix::Run("rustup component add rust-analyzer")),
    (
        "typescript",
        Fix::Run("npm install -g typescript-language-server typescript"),
    ),
    ("python", Fix::Run("npm install -g basedpyright")),
    ("go", Fix::Run("go install golang.org/x/tools/gopls@latest")),
    (
        "json",
        Fix::Run("npm install -g vscode-langservers-extracted"),
    ),
];

/// What the checks look at.
pub struct Facts<'a> {
    pub terminal: Terminal,
    pub true_color: bool,
    pub keys: KeyProtocol,
    pub icons: IconSet,
    pub nerd_font: bool,
    pub clipboard: bool,
    pub languages: &'a [skink_lsp::Language],
    pub root: &'a Path,
    pub agents: Vec<&'static str>,
    pub git: Git,
    /// What `$VISUAL` or else `$EDITOR` starts.
    pub editor: Option<String>,
}

/// Whether git opens Skink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Git {
    NotInstalled,
    Other,
    Skink,
}

pub fn checks(f: &Facts) -> Vec<Check> {
    let check = |name: &str, good: bool, yes: &str, no: (&str, Fix)| Check {
        name: name.into(),
        state: if good { State::Good } else { State::Missing },
        detail: if good { yes } else { no.0 }.into(),
        fix: if good { Fix::None } else { no.1 },
    };
    let font = match (f.icons, f.nerd_font) {
        (IconSet::Nerd, _) => check("Icon font", true, "Nerd Font icons", ("", Fix::None)),
        (_, true) => check(
            "Icon font",
            false,
            "",
            (
                "a Nerd Font is installed; choose it in your terminal, then set \"icons\": \"nerd\"",
                font_fix(f.terminal),
            ),
        ),
        (_, false) => check(
            "Icon font",
            false,
            "",
            (
                "no Nerd Font found; plain icons are used",
                Fix::Package("font-pack"),
            ),
        ),
    };
    let mut out = vec![
        check(
            "Full colour",
            f.true_color,
            "24-bit colour",
            (
                "only 256 colours (COLORTERM is not set)",
                true_color_fix(f.terminal),
            ),
        ),
        check(
            "All key chords",
            f.keys == KeyProtocol::Kitty,
            "the kitty keyboard protocol is on",
            keys_fix(f.terminal),
        ),
        font,
        check(
            "Clipboard",
            f.clipboard,
            "the system clipboard works",
            match f.terminal {
                Terminal::Tmux => (
                    "copying goes through tmux (OSC 52)",
                    Fix::Copy {
                        file: TMUX,
                        text: "set -s set-clipboard on",
                    },
                ),
                _ => (
                    "copying goes through the terminal (OSC 52); paste with the terminal's own key",
                    Fix::None,
                ),
            },
        ),
    ];
    if f.git != Git::NotInstalled {
        out.push(check(
            "Git",
            f.git == Git::Skink,
            "commit messages and git difftool open Skink",
            (
                "commit messages or git difftool open something else",
                Fix::Setup(Group::Git),
            ),
        ));
    }
    let editor = f.editor.as_deref().unwrap_or("nothing");
    out.push(check(
        "Default editor",
        setup::is_skink(editor),
        "Ctrl-G in AI tools, gh and crontab open Skink",
        (
            &format!("VISUAL / EDITOR start {editor}, not Skink"),
            Fix::Setup(Group::Editor),
        ),
    ));
    for l in f.languages {
        let found = l
            .servers
            .iter()
            .find(|s| skink_lsp::find_server(s).is_some());
        let used = l.root_markers.iter().any(|m| f.root.join(m).exists());
        let name = format!("{} code help", l.id);
        match (found, used) {
            (Some(s), _) => out.push(check(&name, true, &s.program, ("", Fix::None))),
            (None, true) => {
                let wanted: Vec<&str> = l.servers.iter().map(|s| s.program.as_str()).collect();
                let fix = SERVERS
                    .iter()
                    .find(|(id, _)| *id == l.id)
                    .map_or(Fix::None, |s| s.1.clone());
                out.push(check(
                    &name,
                    false,
                    "",
                    (&format!("{} is not installed", wanted.join(" or ")), fix),
                ));
            }
            // Not used here: nothing to fix.
            (None, false) => {}
        }
    }
    out.push(check(
        "AI agents",
        !f.agents.is_empty(),
        &f.agents.join(", "),
        ("none found; :agents lists what can be installed", Fix::None),
    ));
    out
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok()
}

fn facts<'a>(
    keys: KeyProtocol,
    icons: IconSet,
    languages: &'a [skink_lsp::Language],
    root: &'a Path,
) -> Facts<'a> {
    Facts {
        terminal: terminal(&env),
        true_color: crate::theme::true_color_env(),
        keys,
        icons,
        nerd_font: crate::icons::nerd_font_installed(&skink_config::font_dirs()),
        clipboard: arboard::Clipboard::new().is_ok(),
        languages,
        root,
        agents: agents::KNOWN
            .iter()
            .filter(|k| agents::install_of(k) != agents::Install::NotFound)
            .map(|k| k.label)
            .collect(),
        git: match setup::plan(Group::Git) {
            _ if skink_lsp::find_in_path("git").is_none() => Git::NotInstalled,
            Ok(c) if c.is_empty() => Git::Skink,
            _ => Git::Other,
        },
        editor: ["VISUAL", "EDITOR"]
            .into_iter()
            .filter_map(env)
            .find(|v| !v.trim().is_empty()),
    }
}

/// `skink --doctor`: the checks as text.
pub fn report() -> String {
    let keys = match crate::enhanced_keys_supported() {
        true => KeyProtocol::Kitty,
        false => KeyProtocol::Legacy,
    };
    let root = std::env::current_dir().unwrap_or_default();
    let mut out = format!("skink {}\n\n", env!("CARGO_PKG_VERSION"));
    for c in checks(&facts(
        keys,
        IconSet::auto(),
        &skink_lsp::default_languages(),
        &root,
    )) {
        let mark = match c.state {
            State::Good => "ok",
            State::Missing => "--",
        };
        out.push_str(&format!("{mark}  {:<22} {}\n", c.name, c.detail));
        if c.fix != Fix::None {
            let fix = c.fix.to_string().replace('\n', "\n        ");
            out.push_str(&format!("      {fix}\n"));
        }
    }
    out
}

impl App {
    fn setup_checks(&self) -> Vec<Check> {
        let (langs, root) = (self.lsp_languages(), self.project_root());
        checks(&facts(self.keys_protocol, self.icons, &langs, &root))
    }

    /// `:setup [fix NAME | apply GROUP [WHAT]]`
    pub(crate) fn setup_cmd(&mut self, args: &[&str]) {
        if let ["apply", group, what @ ..] = args
            && let Some(g) = Group::from_name(group)
        {
            return self.apply_setup(g, &what.join(" "));
        }
        let all = self.setup_checks();
        let Some(("fix", name)) = args.split_first().map(|(a, rest)| (*a, rest.join(" "))) else {
            return self.open_setup(all);
        };
        let Some(c) = all.into_iter().find(|c| c.name == name) else {
            self.doc.editor.message = Some(format!("No check named {name}"));
            return;
        };
        match c.fix {
            Fix::None => {
                self.doc.editor.message = Some(format!("{}: {}", c.name, c.detail));
            }
            Fix::Copy { file, text } => {
                self.clip.set(text, self.osc52);
                self.doc.editor.message = Some(format!("Copied; paste it into {file}"));
            }
            Fix::Run(cmd) => self.run_command(&format!("term {cmd}")),
            Fix::Package(p) => self.start_install(vec![Spec::Name(p.into())]),
            Fix::Setup(g) => self.open_setup_plan(g),
        }
    }

    fn open_setup(&mut self, all: Vec<Check>) {
        let items = all
            .into_iter()
            .map(|c| Item {
                label: format!(
                    "{} {}",
                    match c.state {
                        State::Good => self.icons.check(),
                        State::Missing => self.icons.warning(),
                    },
                    c.name
                ),
                detail: match &c.fix {
                    Fix::None => c.detail,
                    fix => format!("{}; {}", c.detail, fix.to_string().replace('\n', " ")),
                },
                tag: match c.fix {
                    Fix::None => "",
                    Fix::Copy { .. } => "copy",
                    Fix::Run(_) => "run",
                    Fix::Package(_) => "install",
                    Fix::Setup(_) => "set up",
                },
                target: Target::Command(format!("setup fix {}", c.name)),
            })
            .collect();
        let p = Picker::choices("Setup: Enter fixes the selected line", items);
        self.set_overlay(Overlay::Picker(Box::new(p)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminals_are_recognised_multiplexers_first() {
        type Env = &'static [(&'static str, &'static str)];
        let cases: &[(Env, Terminal)] = &[
            (
                &[("TMUX", "/tmp/x"), ("KITTY_WINDOW_ID", "1")],
                Terminal::Tmux,
            ),
            (&[("TERM", "xterm-kitty")], Terminal::Kitty),
            (
                &[("REX_BLOCK", "block:1"), ("GHOSTTY_RESOURCES_DIR", "/x")],
                Terminal::Rex,
            ),
            (&[("TERM", "xterm-rex")], Terminal::Rex),
            (&[("TERM_PROGRAM", "iTerm.app")], Terminal::ITerm),
            (&[("WT_SESSION", "x")], Terminal::Windows),
            (&[("TERM", "xterm-256color")], Terminal::Other),
        ];
        for (env, want) in cases {
            let var = |k: &str| env.iter().find(|e| e.0 == k).map(|e| e.1.to_owned());
            assert_eq!(terminal(&var), *want, "{env:?}");
        }
    }

    #[test]
    fn missing_things_come_with_a_fix_and_good_ones_do_not() {
        let facts = |good: bool| Facts {
            terminal: Terminal::Tmux,
            true_color: good,
            keys: if good {
                KeyProtocol::Kitty
            } else {
                KeyProtocol::Legacy
            },
            icons: if good {
                IconSet::Nerd
            } else {
                IconSet::Unicode
            },
            nerd_font: good,
            clipboard: good,
            languages: &[],
            root: Path::new("/"),
            agents: if good {
                vec!["Claude Code"]
            } else {
                Vec::new()
            },
            git: if good { Git::Skink } else { Git::Other },
            editor: good.then(|| "skink".to_owned()),
        };
        for c in checks(&facts(true)) {
            assert_eq!((c.state, c.fix), (State::Good, Fix::None), "{}", c.name);
        }
        let bad = checks(&facts(false));
        assert!(bad.iter().all(|c| c.state == State::Missing));
        let fix = |name: &str| bad.iter().find(|c| c.name == name).unwrap().fix.clone();
        assert!(matches!(fix("Full colour"), Fix::Copy { file: TMUX, .. }));
        assert_eq!(fix("Git"), Fix::Setup(Group::Git));
        assert_eq!(fix("Default editor"), Fix::Setup(Group::Editor));
        assert_eq!(fix("Icon font"), Fix::Package("font-pack"));
    }
}
